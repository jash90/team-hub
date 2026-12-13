# team-hub

## Waiting on pull requests
- This repo has no "CI" workflow: a PR gets only the Pullfrog review (CodeRabbit is skipped).
- Wait on a PR with `~/.local/bin/pr-wait-team-hub <PR>`, run in the background after the push has landed.
  Never use the global `pr-wait`: it waits for the `ready-check` job of accounting-app's CI workflow, never
  exits green here, and the user then has to paste the PR link by hand.
- `pr-wait-team-hub` is its own copy of `pr-wait` (from accounting-app #2114): repo `jash90/team-hub`, no CI
  awaited, and Pullfrog's verdict is its latest APPROVED / CHANGES_REQUESTED review or COMMENTED review with
  a body, so a COMMENTED summary followed by an empty APPROVED counts as approved. Exit codes as in `pr-wait`:
  0 green and approved, 1 a check failed, 2 findings or unresolved threads, 3 HEAD moved, 4 merged or
  closed, 5 timeout. Port fixes made to the global `pr-wait` by hand.
- It wakes on the ghevents feed (webhook 721852115 of this repo sends `pull_request`, `workflow_job`,
  `pull_request_review`, `pull_request_review_thread`): a review verdict, or the end of any Pullfrog run whose
  name contains `#<PR>` ("Review #N", "Review new commits on #N", "Respond to mention on #N"). Fallback check
  every 5 minutes.
- There are no server tests in CI: run `cargo test --workspace --all-features` locally, and in `web/` run
  `npm run typecheck`, `npm run build` and `npm test`.
