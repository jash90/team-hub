# TEAM-60 handoff (2026-12-07): DONE

**Merged:**
- #62 (9cf00f1): GitHub isolated per organization.
- #63 (6a8a572): Jira isolated per organization.
- #64 (857ac62): agent and e2e runners per organization (heartbeat/claim records the token's org; `requeue_stale` ignores a runner heard for another org); wiki links, referrers and import per org; parent page of another org = missing; docs: one cloud runner per org, made by hand on Railway.
- #65 (9049bb0): GitHub deliveries with no org are shown to nobody (user's decision); `gh_unfinished_installation` + "Finish connecting" note for the org that started an install; claim moves the installation's org-less deliveries; deliveries after a disconnect belong to nobody. Also fixed `web` build text check (5 missing Polish server texts, 1 stale).

TEAM-60 is **Done** in teamhub (comment 9082). Branches deleted, no worktrees.

**Next:** TEAM-68 (GitHub PR 4: per-run installation tokens for runners, GitHub account linking instead of `github_login`, drop legacy token/webhook) → TEAM-61 → 62 → 63 → 64. Plan: `~/.claude/plans/sprawd-dok-adnie-zadania-na-clever-umbrella-of-7e6083ec-c0dc-4b16-a76c-b70162004311.md`.

**Left for later:**
- Runner ids are instance-wide (409 for another person's id, whatever the org).
- Shared runner needs an instance admin token; `push::admin`/`push::account` check the account, not membership (both TEAM-62).
- "Key taken" oracles for project/space keys (TEAM-61).
- `manual_webhooks` hint in GitHub state joins org 1's manual deliveries with another org's installation repos.
- Wiki FTS referrer lookup LIMIT 500 runs before the org filter.
- Old cross-org `link`/`issue_link` rows not cleaned (no reader shows them).

**Gotchas:**
- Do not run `cargo fmt --all`. Never commit `.claude/`, `.ruv-swarm/` or the png.
- The only CI is Pullfrog: run `cd web && npm run build` yourself (it checks server texts have Polish).
- Workspace: 1266+ tests pass.
