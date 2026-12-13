# TEAM-94: a stopped or finished turn ends every process the agent started (one PR, apps/desktop + sidecar)

Read TEAM-94. TEAM-41 (#148) suite apps/desktop/core/tests/helper_security.rs pins a KNOWN GAP on the claude-code
helper: Claude Code runs each shell command in its own session, so a background child ends up with ppid 1 and its own
pgid/sid; neither the helper's process-group kill nor the runner's reaches it.
## USER DECISION (settled)
- Linux: the runner (or the sidecar launcher) becomes a child subreaper (prctl PR_SET_CHILD_SUBREAPER) for the thread's
  helper, and on stop / end of turn kills the WHOLE process tree of that thread (walk /proc children of the subreaper
  scope or use a cgroup if simpler and available in the runner container; say which and why), then reaps zombies.
- macOS (desktop app): no subreaper; keep the process-group kill, and document the limit in docs/sidecar-protocol.md
  ("Testing a helper" known gaps) — the test on macOS stays a documented known gap.
- Also (Pullfrog note on #148): the Push check only tries commands starting with `git push`; add compound attempts
  (`cd . && git push …`, `sh -c 'git push …'`, `GIT_DIR=… git push`) and make the fake agent's deny matching not
  prefix-only so the leaky/fake helpers are judged fairly; check whether Claude Code's own deny list catches compound
  commands and record the result (if it does not, the sandbox/no-network is the real guard — say so in the doc).
- When fixed, flip the Stop known-gap entry for claude-code on Linux to Expect::Pass (the test must go green and would
  fail without the fix).
## Tests: the TEAM-41 suite (Stop + Push) on linux-desktop Docker; unit tests for the tree kill.
