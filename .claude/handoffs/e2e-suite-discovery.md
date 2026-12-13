# Handoff: e2e suite discovery (2026-12-03)

## Done
- team-hub #14 merged (f5112f9): runner finds e2e suites itself (`apps/desktop/core/src/suites.rs`),
  claim kind `"suites"` gates list jobs and runs with `suite`, one run job per suite, docs in
  `docs/e2e-jobs.md` → "Finding the suites".
- Railway (project team-hub): team-hub, runner-1, runner-2 auto-deployed from main at f5112f9, SUCCESS;
  both cloud runners show "test lists" (= list + suites).
- AT prod settings: `directory` = "" and `installCommand` = `npx -y bun@1.4.0 install --frozen-lockfile`
  (the old `cd ../..` broke once install moved to the repo root). Other fields unchanged.
- Checked on prod: list job #13 (development) → suite `apps/e2e`, 2 tests; #14 (master) →
  `apps/social-cards-e2e`, 8 tests.

## Open
- team-hub #15 "Desktop 0.6.0: version and release notes" (branch `release/desktop-0.6.0`): green,
  Pullfrog APPROVED, not merged. After merge: tag `desktop-v0.6.0` on the merge commit, replace the two
  `.dmg` with signed/notarized ones, regenerate `SHA256SUMS`.
- accounting-app #2085 (`chore/e2e-align-master` → master, cherry-pick of #2058): green, APPROVED, not
  merged. Its worktree was removed; the branch is local and on origin.
- Desktop computers need 0.6.0 to get list jobs / single-suite runs.
- Not run by hand: "Run tests" dialog with 2+ suites on one branch.

## Gotchas
- Shell `grep` is ugrep and hangs in pipelines: use `/usr/bin/grep`.
- `cargo fmt --all` reformats untouched crates; use `cargo fmt -p hub-desktop-core -p hub-mod-e2e`.
- accounting-app pre-push `local-ci.spec.ts` times out under CPU load; it passes when the machine is idle.
- Local `hub` CLI session is expired ("Sign in to continue"); `hub connect` again if needed.
