# TEAM batch 2 (2026-12-06): easy → medium, merge on Pullfrog APPROVED

Rules: only TEAM; open questions → issue's recommendation, recorded in PR + issue comment; assign
to Bartłomiej Zimny; merge `gh pr merge N --squash --delete-branch --subject "<title> (#N)"`.

## Merged (all deployed)
#37–#48: TEAM-23, 47, 43, 16/15, 21, 13, 17, 75, 18, 3, 5 (+ epics 1, 20, 44 closed).
#49–#52 TEAM-66/67: repos from list (`GET /api/projects/{key}/repositories`), branch paging, `project.branch_pattern`,
desktop base branch from server (`git::create_worktree_from`, `nearest_base`). Per-install uniqueness → TEAM-54.
#53 TEAM-69 backend: `mail_outbox` + `services/outbox.rs` `Postman` (5/s, idempotency key per row, 429/401/403 pause),
send-time checks, signed `/api/mail/unsubscribe`, `/api/me/mail`. #54 web Settings → Notifications + language sync.
#58–#59 TEAM-54 Done (triggers instead of NOT NULL; rollback only to #58). #55–#57 TEAM-70: Resend webhook `/api/mail/resend` (Svix sig) → `mail_suppression`; kind `watching` grouped 5 min
(`batch_id`); daily digest 8:00 schedule tz (`mail_digest`, unread notifications). TEAM-69/70 Done.

## Open
- TEAM-77 (new): desktop "Clone" button, needs installation tokens (GitHub plan PR 4).
- TEAM-55 IN PROGRESS: part 1 merged (#60, deployed): `org_setting`/`org_secret`, instance values copied to org 1
  (globals kept for rollback), agents key/cap/worker per org, Jira/Confluence per org, schedule + digest per org.
  Part 2 left: private-address rule for integration URLs (connect-time DNS check, redirects, IP literals, env opt-out,
  Config::for_tests allows, server.pl.ts text). Deferred: Jira importer finds project by key across orgs (isolation work).
  Mail subject "company" = sender name until org name (TEAM-62); org_member.role not synced on role change (TEAM-62).
- Hard, not started: TEAM-56–65, 68, 8–12, 32–41, 25–30. TEAM-76 keeps epic TEAM-14 open.

## Gotchas
- No server CI workflow: "green" = Pullfrog only. Run `cargo test --workspace --no-fail-fast`
  before every push (77 test binaries).
- `rustfmt --edition 2021` on touched files only; never `cargo fmt` workspace-wide.
- pr-watch: start ~30–60 s after push with `--wait-change`; it may still exit on WAITING, rerun.
- Local UI check: `TEAM_HUB_PORT=8093 TEAM_HUB_DATA_DIR=<scratch> TEAM_HUB_LANDING=off
  target/debug/team-hub`, POST /api/setup demo:true; delete `.playwright-mcp/` after.
- Deploy watch: `railway status --json`, service `team-hub` latestDeployment status+commitHash; runners skip when untouched.
- Plans: ~/Downloads/team-hub {GitHub…, organizacje…} — plan.md.
