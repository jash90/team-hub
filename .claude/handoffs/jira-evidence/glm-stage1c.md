Fix the remaining defects N1..N7 of the second review (/private/tmp/claude-501/-Users-bartlomiejzimny-Projects-team-hub/e5abb22c-8acb-4cfb-891b-1d9819da0c91/scratchpad/delegate/review-stage1b.md.out) in the uncommitted Jira import change in this directory (yours; earlier briefs /private/tmp/claude-501/-Users-bartlomiejzimny-Projects-team-hub/e5abb22c-8acb-4cfb-891b-1d9819da0c91/scratchpad/delegate/glm-stage1.md and /private/tmp/claude-501/-Users-bartlomiejzimny-Projects-team-hub/e5abb22c-8acb-4cfb-891b-1d9819da0c91/scratchpad/delegate/glm-stage1b.md; same rules: no commit, English identifiers and comments, no AI attribution, rustfmt width 150 for touched files, no real Jira, unreleased migrations may be rewritten). Check each against the code first; when one is wrong say why.

Decisions:
- N1: jira_pending.remote_updated only ever holds a version whose fields were really written here.
- N2, N3: take the start of the run from Jira's clock (serverInfo.serverTime, on Cloud and Server; when absent use the earlier of now and the newest `updated` seen); write the cap in the offset of the cursor text; without a usable zone subtract one more hour.
- N4: order re-reads by when they were last tried.
- N5: the first answer that is not about the issue (401, 429 or 5xx after retries, unreachable) ends the re-reads of this run, notes it once, leaves rows and reasons alone; check cancellation before every re-read.
- N6: keep a 404 row, count consecutive 404s, drop it with a note at the third.
- N7: a child whose parent is not here yet is pending and is given its parent when that arrives.
- Stale reads: an answer older than the version stored here never overwrites it (compare as instants, "newer than", not "different"). A full import or overwrite_local must still be able to apply Jira's fields when the versions are equal.
- Expose, for the coming write-back, one function in import.rs or a new small file: pub(crate) fn record_pushed(tx, issue_id, pushed) that stores Jira's `updated` after a push, the new fingerprint, and the newest changelog id and time, and that for an issue that is still incomplete writes jira_pending.remote_updated instead of jira_issue.remote_updated. Test that after it an import of the same version changes nothing and adds no history, and that a later change in Jira arrives once.

For each the test that fails before the fix, named in the report. End: cargo test -p hub-mod-jira twice, cargo check --workspace. New report texts get Polish translations in web/src/i18n/server.pl.ts.
Final message: per item path:line or why not; tests; results as printed; not checked.
