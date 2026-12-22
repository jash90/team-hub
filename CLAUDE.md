# team-hub

## Branches
- Pull requests target `development`, not `main`: start a branch from `origin/development` and open it with
  `gh pr create --base development`. Squash them, as before.
- A push to `development` builds an image (`.github/workflows/development-image.yml`) that the development
  instance takes on its own within a few minutes. That is where a change is tried.
- `main` is production: a push there deploys. It gets `development` through a pull request of its own, with a
  merge commit and never a squash (a squash would leave the two branches with different histories), and only
  once the owner has tried it and said so.
- A fix that cannot wait goes to `main` directly; merge `main` back into `development` right after.

## Waiting on pull requests
- A pull request is green when `ready-check`, the last job of the `CI` workflow (`.github/workflows/ci.yml`),
  is green and Pullfrog approved it (CodeRabbit is skipped). CI runs on every pull request, whatever its base,
  and on every push to `main` and `development`: the Rust tests of the whole workspace, the generated TypeScript
  types against the committed ones, the build and tests of `web/`, and the types of `apps/desktop/ui`. GitHub
  starts no run for a pull request that conflicts with its base.
- Wait on a PR with `~/.local/bin/pr-wait-team-hub <PR>`, run in the background after the push has landed. The
  script has to require `ready-check` on the PR's HEAD: while no CI run is there it waits, and never answers
  green. Never use the global `pr-wait`: it takes Pullfrog's COMMENTED summary for findings, also when an empty
  APPROVED follows it.
- `pr-wait-team-hub` is its own copy of `pr-wait` (from accounting-app #2114): repo `jash90/team-hub`, and
  Pullfrog's verdict is its latest APPROVED / CHANGES_REQUESTED review or COMMENTED review with a body, so a
  COMMENTED summary followed by an empty APPROVED counts as approved. Exit codes as in `pr-wait`: 0 green and
  approved, 1 a check failed, 2 findings or unresolved threads, 3 HEAD moved, 4 merged or closed, 5 timeout.
  Port fixes made to the global `pr-wait` by hand.
- It wakes on the ghevents feed (webhook 721852115 of this repo sends `pull_request`, `workflow_job`,
  `pull_request_review`, `pull_request_review_thread`): the end of the branch's last job or of one that failed, a
  review verdict, or the end of any Pullfrog run whose name contains `#<PR>` ("Review #N", "Review new commits
  on #N", "Respond to mention on #N"). Fallback check every 5 minutes.
- To run the same checks before a push: `cargo test --workspace --all-features`, and in `web/` `npm run build`
  (it includes `npm run typecheck`) and `npm test`. CI does not run the end-to-end tests in `e2e/`.
- A Rust test that lacks what it needs skips itself and counts as passed. In CI these are above all the security
  checks of the real Claude Code and Codex helpers (`apps/desktop/core/tests/helper_security.rs`), so run them
  yourself after a change to a helper: `scripts/codex-security-suite.sh` runs the `codex::` ones and no others;
  the `claude_code::` ones need `npm ci` in `apps/desktop/sidecar` first (docs/sidecar-protocol.md § Testing a
  helper).
