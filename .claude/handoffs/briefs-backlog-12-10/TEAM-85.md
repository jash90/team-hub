# TEAM-85: a read-only Jira project must not hand out keys Jira will reuse (one PR)

Ticket: read it (get_issue TEAM-85). Today: a project linked to Jira with two-way sync OFF numbers local issues from the
local sequence; the import raises `issue_seq` to Jira's highest number (crates/hub-app/src/services/issues/import.rs:146),
so the next local issue takes N+1, and when Jira later creates N+1 the import skips it as a key clash
(modules/jira/src/import.rs ~2864, `report.skipped` + `jira_pending` ~2419-2421) — silently for webhook/scheduled reads,
and the status route only fills `problems`/`localIssues` when two-way sync is on (modules/jira/src/routes.rs ~640; UI
modules/jira/web/index.tsx ~1395-1419).

## USER DECISION (settled)
- Separate numbering range: in a project that has a Jira link (`jira_project` row) and two-way sync OFF, an issue created
  in team-hub gets a number from a separate range starting at 100000 (first one KEY-100000 or KEY-100001 — pick one, say
  which in the PR body), never from the Jira-driven sequence. Creation keeps working everywhere (create dialog, MCP
  create_issue, exploration findings → issue, intake, etc.: all go through `Tx::issue_number`,
  crates/hub-app/src/services/issues/create.rs:111 and crates/hub-app/src/app.rs:104-107). Jira gives keys only when
  two-way sync is on (`gives_keys` = `write_back::is_on`, modules/jira/src/create.rs:40) — leave that path unchanged.
- Key clashes with Jira are visible in the project's sync status for read-only projects too (not only with two-way sync):
  list the Jira keys skipped because the key is taken locally (from `jira_pending`), with the local issue holding the key,
  in the route payload and the Jira settings UI (Polish copy). Webhook and scheduled reads must also leave a trace there
  (they create no job today).

## Points to settle in code (say what you chose in the PR body)
- Range counter: derive from the project's existing numbers >= 100000 (max+1) inside the same transaction, or a separate
  stored counter — must be race-free under concurrent creates (look at how issue_seq is bumped today).
- Two-way sync switched on later (`switch_on`, modules/jira/src/write_back.rs ~529, marks local-only issues in
  `jira_local`): issues in the 100000 range keep their keys; new issues then get keys from Jira as today. Check nothing in
  switch_on/push assumes local numbers are below Jira's.
- Existing clashes in other projects (local N+1 issues created before this fix): not renumbered; they show up in the
  new clash list. The PDF project is team-hub-only (no Jira link) and is unaffected.
- A project without a Jira link: unchanged (plain local sequence).

## Tests (write first)
- Extend modules/jira/tests/import_safety.rs (~169-221) and jira_import.rs (~616) with the ticket's scenario: Jira keys
  up to N, create an issue here → key in the 100000 range; then a Jira read brings N+1 → imported as N+1, nothing skipped.
- A forced clash (local issue holding a key Jira later uses, created the old way) → appears in the status payload for a
  read-only project, also after a webhook-triggered read.
- Project without Jira link and project with two-way sync: numbering unchanged.
- Web test for the clash list rendering if the module has web tests.
