# TEAM-40: the cloud runner image carries Claude Code and Codex, and RUNNER_ENGINES picks what it announces (one PR)
Epic TEAM-31; read TEAM-40, docs/engines-and-providers.md, docs/runners.md, docs/cloud-runner.md, apps/runner/Dockerfile,
apps/runner/README.md. Merged: TEAM-37 (#165, codex helper: sidecar codex engine driving `codex exec`, key as
CODEX_API_KEY, a shared runner announces codex only when the helper and the Codex CLI are present), TEAM-36, TEAM-41 suite
(apps/desktop/core/tests/helper_security.rs has a codex line that SKIPS when no Codex CLI is installed).
## USER DECISION (settled)
- One image with both engines. Install the Codex CLI at a PINNED version in apps/runner/Dockerfile (the version the
  TEAM-37 helper expects; find where it is pinned) and keep it updatable (Dependabot/renovate if the repo uses one for
  the Dockerfile/npm; else document the bump procedure).
- RUNNER_ENGINES env (comma list, e.g. "claude-code,codex"; default: every engine whose helper+CLI is present) decides
  what the runner announces; unknown names refused at start with a clear log line. Document all runner env vars in one
  table (docs/cloud-runner.md / apps/runner/README.md).
- The image size growth noted in the PR body (before/after) — build the image on linux-desktop with docker to measure
  (do not push any image anywhere; Railway builds from the repo).
- Make the TEAM-41 codex suite line run for real in the gate: either run it inside the runner image in a test step, or
  install the pinned Codex CLI in the gate container path the tests use; if not feasible, document exactly how to run it
  and run it once yourself on linux-desktop (report results).
## Tests: RUNNER_ENGINES parsing/announcement tests; docker build succeeds on linux-desktop; codex suite run result.
