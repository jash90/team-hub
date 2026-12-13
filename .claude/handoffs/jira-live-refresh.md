# Jira: live refresh and epic pickers (2026-11-30)

Done and merged: PR #6 (`dbd407d`, tests), PR #7 (`a448a57`, feature). Pullfrog: no findings on either (reviewed before the merge).
- `jira.issue` is emitted from `Importer::store_one` (after RELEASE, Created/Updated) and when a deferred parent is set; the activity feed leaves it out.
- `web/src/epics.ts` is the one place that asks for epics (by type level).
- Tests in `crates/hub-server/tests/github.rs` date pull requests with `days_ago`; do not write fixed dates where the drift rule looks.

Checked on production before the fix: sync TH <-> Jira of THSYNC works in both directions (pull every 5-6 min). THSYNC is imported with sending on; test issues THSYNC-11..17 are deleted on both sides. AT was not written to.

Open:
- Live refresh is not yet checked on production (only locally, with the fake Jira).
- A local type "Epic" that Jira refuses is still offered next to "Epik".
- An issue deleted in Jira stays in TeamHub without a notice.
- Unchecked in the sync test: attachments, order, other assignees, Jira being down.
- Remote branches `jira-live-refresh` and `stable-tests` still exist.
