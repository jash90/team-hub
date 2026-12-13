# Run tests by branch — handoff (2026-12-03)

## Done
- PR #13 squash-merged into main as 1b052bd; branch `feat/run-tests-by-branch` deleted.
- "Run tests" dialog: pick a branch (GitHub API, person's own `github_token`), a runner lists its tests
  (`e2e list --reporter json`, job kind `list`), tick from that list, run pinned to the listed commit.
- Server: `modules/e2e/src/{catalog.rs,branches.rs}`, migration adds `e2e_job.kind/branch`,
  `e2e_runner.kinds`, table `e2e_catalog`. Claims send `kinds`; old runners never get list jobs.
- Desktop runner: `apps/desktop/core/src/jobs.rs` `list_tests`, stdout captured (16 MB), not logged.
- Web: `modules/e2e/web/{run-dialog.tsx,branch-picker.tsx}`; picker/selection use string ids.
- e2e bumped to 0.26.1, @e2e-dev/web 0.17.2. Docs: `docs/e2e-jobs.md` "Listing a branch's tests".

## Open / not verified
- Never tried with a real desktop app and real repo (runner simulated via API).
- Not clicked: "Try again" after a failed list, English UI.
- Closing the dialog leaves its list job; a job no runner can take stays queued in the jobs panel.
- A typed ref (no GitHub key) is re-listed on every open (cache is per commit).

## Gotchas
- Repo has no prettier config: never run `prettier --write` on existing files (it rewrote them to
  double quotes / 80 cols once; restored in ba092ba). New files: `--single-quote --print-width 200`.
- `desktop-check.yml` runs only for `apps/desktop/**` changes; web-only commits get no CI.
- Personal-key hint text must stay identical in agents and e2e modules (+ server.pl.ts).
- Real `e2e list` output is a fixture: `modules/e2e/tests/fixtures/list-real.json`.
