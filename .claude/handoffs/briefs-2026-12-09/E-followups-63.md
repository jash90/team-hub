## PR E: TEAM-63: Follow-ups from the reviews of the scenarios and model-package PRs
Branch from origin/main f771633. A parallel lane (feature/TEAM-24-repo-agnostic) rewrites the runner's no-suite path
(`apps/desktop/core/src/jobs.rs` ~2310) and adds the next e2e migration; this PR adds NO migration (the delivery state already
exists in `e2e_job.pull_request_state/_url/_number/_branch/_error`, `modules/e2e/src/schema.rs:379-384`). Keep diffs focused.

1. Notes from Pullfrog's review of #128 (`pr128-notes.md` in this folder):
   - `put_model_packages_in_place` (`apps/desktop/core/src/jobs.rs` ~L1172 early return on `.complete`, sweep at ~L1619-1634):
     also sweep `.removing-*` asides under the lock when the folder is already complete, so an aside left by a kill after the
     rename is deleted. Test: a complete folder plus a stale aside → the aside is gone after `model_packages`.
   - Run the blocking lock + placement in `tokio::task::spawn_blocking` instead of on the async worker.
   - `docs/agent-runs.md`: reword the save-wait text to the real behaviour (a fetch that times out gives the save 502
     `UNREACHABLE`; a waiter can take over and fetch again, up to about 40 s in total). Code unchanged.
2. Issues filed from exploration findings get absolute links. `findingDescription` (`modules/e2e/web/actions.tsx:154`; run link
   :165 via `runPath` `modules/e2e/web/shared.tsx:53-54` = `/p/<key>/tests?run=<id>`; screenshot :172 via `artifactUrl`
   shared.tsx:146-147 = `/api/m/e2e/artifacts/<id>`) is used by the single dialog (actions.tsx:231) and the bulk path (:297).
   Build both links from `E2eProjectTests.baseUrl` (`modules/e2e/src/types.rs:233`, filled in `routes.rs:84` from
   `routes.rs:51-62`) and add `&org=<orgId>` to the run link the same way `routes.rs:62` does. If an artifact URL needs a session,
   say so in the PR (the link opens for a signed-in member). Web tests for both paths.
3. A scenarios job's finish no longer waits on GitHub. `finish_job` (`modules/e2e/src/jobs.rs:992`, :1031-1034) calls
   `crate::scenarios::deliver(app, job.id)` synchronously inside the request; it makes 5–7 GitHub calls (up to 20 s each)
   against the runner's 30 s client timeout. Spawn the delivery in the background (the job answers at once with
   `pull_request_state = 'opening'`). `recover_deliveries` (`scenarios.rs:1020`, `UNDELIVERED_MINUTES = 1`, `OPENING_MINUTES = 15`
   at :78-81, run from `lib.rs:376`) stays as the fallback; make sure a spawned delivery and the recovery can never both open a
   PR (claim the row atomically before delivering). Test: finish returns without calling the fake GitHub; exactly one PR.
4. The PR title (`scenarios.rs:869-870`, "e2e scenarios from exploration #{run_id}") must not contain a bare `#<n>`: GitHub
   autolinks it to an unrelated issue or PR of the tested repo. Use "e2e scenarios from exploration run {run_id}" (also in the
   body if it has one). Update tests.
5. "Ponów pull request": a route + button for a scenarios job with `pull_request_state = 'failed'` (editors only, other org 404,
   viewer 403). It reuses `deliver` (and its existing-branch / fallback-branch handling at `scenarios.rs:940-941`), never opens a
   duplicate PR, and refuses when the state is not `failed`. Button in `modules/e2e/web/scenarios.tsx` next to the error. Server and
   web tests; Polish copy.
6. Runner free-text reasons shown to users are still English: add Polish entries in `web/src/i18n/server.pl.ts` (`exact` for
   fixed texts, `patterns` with `{name}`/`{t:name}` for formatted ones, see its header :1-21 and :1197). At least:
   `apps/desktop/core/src/jobs.rs` :893 "The checkout failed: {error}", :961 "No suite to run.", :1595 "Stopped after {} minutes,
   the project's limit for a job.", :1149 "The verification left no report at {shown_report} (e2e run ended with {}){said}", and
   the verdict prefix texts in `scenarios.rs:419-428`. Do NOT translate the :2310 "No e2e suite at ..." text (the other lane
   rewrites it). Optionally cover the remaining runner strings that `web/scripts/check-server-messages.mjs` lists.
7. Prod check of AT run 15 (job #23, PR Raccoon-Software/accounting-app#2145, closed): delivery works, but 0 of 7 regression
   tests verified (3 of 4 repro did). Most regression tests failed by ASSERTION_FAILED because their `agent.assert` repeats
   everything the exploration step claimed, including parts that the same exploration reported as findings (e.g. "Edycja klienta
   i trwałość" asserted the note is saved, while a finding says the note is garbled) and details the step never checked (REGON,
   contact person, bank account on "Dodawanie klienta"). Others ended ACTION_FAILED (turn limit) or ASSERTION_INCONCLUSIVE.
   Fix the regression generator in `modules/e2e/src/scenarios.rs`: a regression test asserts only what the step itself verified
   (its expected outcome, not its narrative), and it leaves out any claim covered by a finding tied to that step or run (those
   are the repro tests' job). Check what fields the report's explore step really carries (schema/report-v1 exploreStep) before
   choosing. Pin with generator tests built from the run-15 shapes (a step whose summary mentions a finding's subject).
   If a step budget for verifying regression tests is clearly too low (turn limit), say so in the PR; do not raise budgets blindly.
