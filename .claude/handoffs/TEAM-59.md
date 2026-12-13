# TEAM-59 handoff (2026-12-07)

**Done:** PR #61 squash-merged as 71a3b43; TEAM-59 is Done in teamhub; the branch is deleted.
Organization isolation of the core: projects (`access.rs`), people (`orgs::require_member`), search,
mentions, wiki, filters, notifications, the change stream (`Event.org_id`, `emit_in`, `emit_to_admins`),
and the Confluence import target (`target_space(conn, org_id, key)`).

**Rule the tests follow:** something of another organization gets the same answer (status and message)
as something that does not exist. In `crates/hub-server/tests/org_isolation.rs` each case compares
"theirs" with "nowhere" (id 9999). Test helpers in `tests/common/mod.rs`: `other_org(app, admin, name, email)`
and `join_org(app, org, user)`.

**Moved to later issues (TEAM-62's description is updated):**
- The e-mail-taken 409 reveals an account in another company → TEAM-62/64.
- A person in two organizations: role, active, name, GitHub login and invitations give 409 until
  these live on the membership → TEAM-62.
- Project, issue and wiki space keys are unique across the instance ("key taken") → TEAM-61.
- `/admin/modules` and `/admin/mail` are open to any organization's admin → TEAM-62/63.
- Modules (GitHub ingest, e2e, runners, Jira users, agent worker) → TEAM-60 (next).
- GitHub `sync_repo`: if the project is deleted mid-sync, the emit fails with a 500 (empty repo only) → TEAM-60.

**Gotchas:**
- Do not run `cargo fmt --all`: it reformats unrelated files, and CI does not check formatting.
- The only CI is Pullfrog; run `cargo test --workspace --locked --no-fail-fast` locally (1258 tests pass).
- Never commit the untracked `.claude/`, `.ruv-swarm/` or `scrum-backlog-to-board.png`.

**Next:** TEAM-60, then TEAM-68 → 61 → 62 → 63 → 64 (plan:
`~/.claude/plans/sprawd-dok-adnie-zadania-na-clever-umbrella-of-7e6083ec-c0dc-4b16-a76c-b70162004311.md`).
