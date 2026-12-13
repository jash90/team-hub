## PR C (wave 2): TEAM-89: A scenario run compares the downloaded result with an expected file
Base: origin/main AFTER PR A and PR B are merged (the coordinator gives the sha). Read 00-shared.md first. Slug
`team89-expected-result`, branch `feature/TEAM-89-expected-result`. Server + web; runner unchanged (it already uploads
download artifacts).

## Step 0: spike (before building the rest; report the result first in your return)
Prove that `browser.waitForDownload(() => agent.act("<click the download button>"))` on e2e 0.26.1 registers a `download`
artifact in report.json when the click happens inside the agent action. Docs: the trigger is any async function and the wait
covers the trigger's whole time (`e2e/node_modules/e2e/docs/reference/web.mdx:1219-1243`). Do it in a scratch folder on
linux-desktop with the pinned e2e version (`modules/e2e/src/scaffold.rs:23-24`) against a tiny local page served with a
download link (no production systems, no model key from production: if a model key is needed and none is available locally,
say so and fall back to checking the e2e source in `e2e/node_modules/e2e` / `@e2e-dev/core` for how `waitForDownload`
listens: page/context `download` event registered before the trigger runs ⇒ any download during the trigger counts).
Fallback if it does not work: the downloading step's generated code uses `browser.waitForDownloads(trigger, { count: 1 })`
or a deterministic trigger; record which one and why.

## Scenario settings
- Append migration: `ALTER TABLE e2e_library_scenario ADD COLUMN expected_file_id INTEGER REFERENCES e2e_test_file(id)`
  and `ADD COLUMN download_position INTEGER` (NULL = last step). Both nullable. Deleting a test file used as an expected file
  → the existing 409 `TEST_FILE_IN_USE` (extend B's check and `usedBy`).
- Settled: the scenario editor gets "Plik oczekiwany" (select of the project's test files, optional) and "Krok, który
  pobiera wynik" (select of the scenario's steps, default "ostatni krok"), shown only when an expected file is set. A
  download position outside 1..n is refused on save; removing steps clamps it back to NULL with a notice.
- Generator: the chosen step's body becomes
  `await browser.waitForDownload(() => agent.act(...))` (header destructures `browser` too); other steps unchanged.
  `step_results` numbering is unaffected (still top-level `kind:"step"`).
- Run start snapshot: new table `e2e_scenario_run_check(job_id PK FK e2e_job CASCADE, expected_file_id NULL FK
  e2e_test_file SET NULL, expected_name, expected_sha256, expected_stored TEXT, outcome TEXT NULL
  (matches|differs|missing|unreadable), differences TEXT (JSON array of strings), download_artifact_id NULL, checked_at)`.
  Keep a reference to the expected bytes for the run: copy the expected file's stored path; if the test file is later
  deleted the check row keeps the name/sha and the comparison of a queued run reports "plik oczekiwany został usunięty".
  Add to `org_tables`, org-deletion batches before `e2e_job`, export fill.

## Comparison (server)
- Hook: in `finish_job` (`modules/e2e/src/jobs.rs:1099-1160`) for a `scenario-run` job that has a check row, after commit,
  run the comparison in `spawn_blocking` and write the outcome in its own write transaction (artifacts are all on the server
  by then: the runner calls finish after `send_results`). A failed or cancelled job without a report → outcome `missing`.
- Actual file: the LAST `download` artifact of the LAST attempt of the scenario result — identify by the report's artifact
  `kind == "download"` (session JSON / report), not by `e2e_artifact.kind` (extension-based). None → `missing` ("Aplikacja
  nie pobrała żadnego pliku").
- New module `modules/e2e/src/compare.rs` (pure, unit-tested): `compare(expected: &[u8], actual: &[u8]) -> Comparison
  { outcome, differences: Vec<String> }`, type by magic bytes of the expected file (and the actual; different types →
  differs "typ pliku: PDF zamiast ZIP"):
  - PDF (lopdf): `Document::load_mem`; page counts differ → "N stron zamiast M" (and still compare common pages); per page
    `extract_text(&[n])`, collapse whitespace, differ → "strona n: tekst się różni" (+ short excerpt of the first difference,
    max ~80 chars). Encrypted/unparsable → `unreadable` with the reason. Cap: 2000 pages.
  - Image (image crate, features png, jpeg, gif, webp only): dimensions differ → "rozmiar WxH zamiast WxH"; else count pixels
    with any RGBA channel delta > 8 → "N pikseli się różni (x%)". Cap: 50 megapixels per image (`unreadable` above).
  - ZIP (zip crate): entry names (sorted) — missing/extra entries listed; each common entry compared recursively by type
    (prefix "plik a/b.pdf: …"); caps: 2000 entries, depth 3, 500 MB total uncompressed, read with `take()` limits (zip-bomb
    safe).
  - Else bytes: equal → matches; else "zawartość różni się (rozmiar a vs b bajtów)"; for .txt/.csv/.json/.html add "e2e mógł
    zamaskować sekrety w pobranym pliku tekstowym" when the report says redaction ran.
  - At most 20 differences kept (+ "i N więcej").
- Add lopdf, image (no default features + the four formats) and zip (workspace version, feature `deflate-flate2`) to
  `modules/e2e/Cargo.toml`; check the docs with ctx7 (`/j-f-liu/lopdf`, `/image-rs/image`) for the exact API of the pinned
  versions.

## Run history (web + API)
- `scenario_runs` (`library_scenarios.rs:366-423`) joins the check: `E2eLibraryScenarioRun` gets `resultCheck: Option<{
  outcome, differences, expectedName, expectedFileId, downloadArtifactId }>`; the run counts as failed when steps passed but
  outcome is not `matches` (or pending check shows "sprawdzanie wyniku…"). `finish_job` job state stays as is (it ignores
  test outcome); the failure is in the scenario run's computed status.
- `RunHistory` (`modules/e2e/web/library-scenarios.tsx:182-241`, after :224): "Wynik zgodny z plikiem oczekiwanym" or
  "Wynik różni się od pliku <name>:" + list; links to the downloaded artifact (`/artifacts/{id}`) and the expected file
  (`/test-files/{id}`). Polish copy in pl.ts, server texts in server.pl.ts.

## Docs
`docs/e2e-jobs.md`: expected result, download step, comparison rules and caps, run status.

## Tests (each fails without the change)
- `compare.rs` unit tests with small fixtures generated in the test (lopdf can write PDFs; image can encode PNG; zip writer):
  same PDF → matches; page count; page text; image dims; pixel delta below/above tolerance; zip missing entry + nested PDF
  difference; bytes; caps (`unreadable`); type mismatch.
- API: scenario with expected file + download position saved/refused; generated code wraps only the chosen step; finish of a
  scenario run with a fixture report containing a download artifact (upload the artifact bytes in the test) → matches /
  differs / missing written and shown in `scenario_runs`; deleting an expected file in use → 409.
- Web node test: RunHistory renders matches/differs lines.
