# TEAM-88: explorations and scenarios use `upload`, not `tap`, on controls that open the system file chooser (one PR)

Read TEAM-88 (get_issue) incl. comments: option 2 (a fixed hint sent by team-hub) is confirmed; run #30 with
`upload "sample:document.pdf"` worked in 6 s instead of 55 s; PDF-5/6/8 were false "button does nothing" findings.

## USER DECISION (settled)
- Server side only (no runner update): one shared hint constant, e.g. "If a control opens the system file chooser, do
  not tap it: use upload with a test file instead; a tap shows nothing because the chooser is native." (write good
  English, keep it short).
- Added to the exploration goal sent to the runner, and to the `agent.act` text of scenario ACTION steps only (not
  sign-in, not regression/repro replays). No "check by hand" flag on findings.
- The hint must never leak into what people see as the goal: test headers, PR titles, the report's goal, scenario/step
  titles. Today the report's `explore.goal` wins over `job.goal` (modules/e2e/src/scenarios.rs ~729) and feeds test
  headers (~403) and PR titles (~970) — strip it or keep the stored goal clean and add the hint only when handing the
  job to the runner (claim). Respect MAX_GOAL_CHARS = 2000 (modules/e2e/src/jobs.rs ~42): the person's goal keeps its
  full 2000; the hint is extra and is not counted against them.
- Emitters to check: library_test.rs (~246 action steps; ~270 sign-in: no hint), scenarios.rs (~313-319, ~365: no
  hint), scaffold.rs (~196). Base is origin/main AFTER TEAM-89 PR C (#141) merged: re-check line numbers.

## Tests (first)
- Claimed exploration goal contains the person's goal + the hint; stored job goal, report goal, generated test header
  and scenarios PR title do not contain the hint.
- A scenario's generated test: action steps carry the hint, sign-in steps do not.
- A 2000-char goal is still accepted.
