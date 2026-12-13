# Jira write-back (TeamHub <-> Jira Cloud)

Merged 2026-11-30: PR jash90/team-hub#1 squashed to main as 0a48736 (branch tip was 723fb0c). The merge deployed production (Railway project team-hub; runner-1 and runner-2 redeploy from main too). Way back: Railway rollback of service team-hub to 02ea1fb7 (e190913); the old server opens the new database (rehearsed).

State: write-back is off for every project in production; no import was started there. The first import of each project reads it whole (MEND_IMPORTS cleared the cursors). Switching write-back on replaces the local order of open issues with Jira's at the first pass.

Decisions: Jira Cloud only; one write account; Jira gives the keys; conflicts go to a person; deleting here does not delete in Jira; restricted content is imported like the rest.
Open for the user: whether deleting here should delete in Jira (recommended: no); whether test project THSYNC (id 10436, board 439) is deleted; they must revoke the token once pasted in chat if not done. Never use that token; the current one is keyvault slug "jira" (delete /tmp/kv_secrets/jira.env after use). Write only to THSYNC.

Tried on the real Jira: team-managed only (all 19 projects of the user are). Company-managed only against the fake.

Known gaps: a second issue possible after a lost create answer while Jira is down; file + API import of one project duplicates comments/work logs; an issue an old importer took for whole completes only when it changes in Jira; 17 of 9193 real texts are not editable from TeamHub; Server paging not touched.

Gotchas
- Importer emits events; actor label "Jira" suppresses write-back. on_event only marks dirty; the worker (write_back::start) sends. No network call in on_event or a transaction.
- MIGRATIONS: append only. cargo test rewrites web/src/bindings.
- Real Jira: simple boards have sprints; parent is cleared with fields.parent null (update.parent.set.none does nothing); changelog status names are untranslated, match by id.
- drop_items only drops numeric remote ids (file imports use digests).
- Tests: jira 305/305; github `code_moves_the_issue…` red on main; desktop-core `a_job_past_its_time…` and hub-server demo_languages flaky under full-run load, pass alone.
- fake: cargo run -p hub-mod-jira --example fake_jira -- 8195 cloud; smoke script in jira-evidence/smoke.py (paths point at the removed worktree).
