# TEAM-60 part 2: cross-org leaks outside GitHub (audit 2026-12-07, main @ 71a3b43)

Line numbers refer to main before PR #62. The rule is the same as in TEAM-59: something of another organization answers like something missing.

## A. Writes into another organization (fix first)
- jira import.rs:1125 `structure()`: `SELECT id FROM project WHERE key = ?1`. With `into_existing`, or a project imported before, the import writes into another organization's project. Use `p.org_id = admin.org`.
- jira routes.rs:574 `switch_write_back`: project by key, no organization check (an admin of org B switches org A's write-back).
- jira routes.rs:641 `decide_conflict`: issue by key → use `issue_access(user)`.
- jira routes.rs:652 `retry_problem` → write_back.rs ~390 `jira_problem WHERE id`: join issue → project, `org_id = user.org`.
- jira routes.rs:609 `sync_now`: matches the key against every organization's `write_back::projects`.
- jira import.rs:3103 `write_links`: `issue WHERE key` creates links to another organization's issues; push.rs:1071 and :1084 push them.
- jira import.rs:2928 `put`: `jira_issue WHERE remote_key` without a project filter. import.rs:1987 `during_import`: `jira_job` by `project_key` without an organization.
- `jira_user` PK is `account` alone (lib.rs:291). It must become `(org_id, account)`. import.rs:1323 `ON CONFLICT (account)` overwrites another organization's mapping.
- jira user matching across organizations:
  - import.rs:1296 `user()` (by id, `jira_user`, e-mail);
  - :835 `prepare` and routes.rs:218 `describe` (`SELECT id, email FROM user`);
  - mapping.rs:245 `by_choice`;
  - routes.rs:226;
  - :1143 project lead.
  Match only among `members_of(org)`. hub-app issues/import.rs:59 does no membership check.
- jira push.rs:145 `is_own` and :151 `account()`: `jira_user` without an organization.
- wiki links.rs:129 `Resolver::new` (`SELECT key FROM project`, `wiki_space` across all organizations), :187 `sync_page` (`issue_id_by_key`, rows.rs:99) and :212 `refresh_referrers` (fts across every organization) store edges across organizations. Displays are filtered.

## B. Reads and interference
- jira jobs.rs:50: one import at a time for the whole instance, and the refusal names another organization's key. Make it per organization (`jira_job.org_id`).
- jira jobs.rs:39 `get`, :43 `list` and :139 cancel: no organization filter.
- jira routes.rs:163 `local_project`; import.rs:93 `stored()`, joined by key (better by `project_id`); import.rs:268 `remote_key`; routes.rs:464 `describe_write_back` (lists every organization's projects); write_back.rs:36 `let_go`.
- agents runs.rs:986 `runners()`, used by `/runners` and :888 `known()`: no organization filter. :746 `pinnable` has no check. :707 the heartbeat does not update `org_id`.
- e2e runners.rs:152 `can_list`, :174 `known`, :140 `pinnable`, :78 `by_id`, :134: no organization filter. :87 `seen` does not update `org_id`.
- e2e ingest.rs:91 `project_keys` covers every organization; used at e2e routes.rs:118. wiki pages.rs:443 `tasks_to_issues`: `SELECT key FROM project`.
- Shared runner: `beat.shared` requires `is_admin()` (instance role). Personal keys are per user, not per (user, org): personal_keys.rs:98.
- Cloud runner: one container per organization, to be documented in apps/runner/README.md and docs/cloud-runner.md. The operator creates them by hand on Railway for now.

## Already correct (do not redo)
- agents worker.rs:56: per-organization cap and `server_setup`. claim (`visible_projects` of the token's organization).
- e2e `next_for` and jobs.
- timeline, reports, confluence (except links and the :110 key oracle).
- wiki `space_access` / `page_access`.
