## TEAM-87: Files attached in Jira are imported as team-hub attachments
Slug team87-jira-files, branch feature/TEAM-87-jira-attachments, from origin/main. Read the ticket TEAM-87 (teamhub MCP get_issue)
first; it holds the diagnosis. Repository rules are in the workflow prompt.

### Problem (verified 2026-12-09 on PDF-1)
- The Jira import never downloads Jira files. `modules/jira/src/import.rs` ~2494-2546: files sent from here are matched through
  `jira_item` (kind `attachment`); every other Jira file only becomes a Markdown line under `## Attachments in Jira`
  (`synced::FILES_HEADING`, `modules/jira/src/synced.rs:38`) in the description.
- The link is the REST `content` URL (`modules/jira/src/remote.rs:539`, `RemoteAttachment {id, filename, url, size}` :179).
  With the Atlassian OAuth connection (TEAM-56) it is `https://api.atlassian.com/ex/jira/<cloudId>/rest/api/3/attachment/content/<id>`,
  which a browser cannot open (403). With the old API-token connection it was the site URL.

### Settled decisions (user, 2026-12-09)
- Jira files become real attachments of the team-hub issue.
- Size limit per file = the same as a file added here: `MAX_ATTACHMENT_BYTES` 25 MB (`crates/hub-app/src/services/issues/attachments.rs:18`),
  counted toward the org storage quota like any attachment (`add_attachment` :51; quota triggers in `crates/hub-app/src/schema.rs` ~918).
  A larger file, or one refused by the quota, stays a working link and is listed in the import report.

### What to build
- Download each Jira file not known yet (`jira_item` kind `attachment` with that remote id) through the Jira client with the org's
  connection (OAuth bearer or API token, whichever the client uses; see `modules/jira/src/client.rs`), OUTSIDE the write transaction
  (fetch first, then write), then `add_attachment(app, tx, issue_id, filename, mime, bytes)` and record `jira_item` (kind `attachment`,
  remote id, the local attachment id) so it is never imported twice and write-back (`remote::file_fingerprint`, `push.rs`) treats it
  as a file that came from Jira (it must not be sent back to Jira).
- Works for the first import, for re-imports into an existing project, and for the periodic/webhook read of linked projects (TEAM-57),
  so already imported projects (AT, FOR, PDF, IMG, NMC, TRB, BTA, THSYNC) get their files on the next read.
- The description keeps a `## Attachments in Jira` section only for files that could not be imported, with a site link
  (`<site base URL>/rest/api/3/attachment/content/<id>`, the site address the project was imported from; never api.atlassian.com).
  When all files are here, the section is removed from descriptions that have it from earlier imports (careful: only that generated
  trailing section, never text a person wrote; check how `synced.rs` / roundtrip handles FILES_HEADING so write-back does not push the
  change as a person's edit, or does so deliberately and consistently).
- A Jira file deleted later: decide and document (suggest: keep the local copy; do not delete data a person may rely on).
- CSV import (`csv.rs`) has no API access: unchanged, but its links must not point at api.atlassian.com either.
- Copy: Settings → Import z Jiry says "Załączniki zostają w Jirze, a opis zawiera odnośniki do nich" (`modules/jira/web/pl.ts`, the
  English source in `modules/jira/web/index.tsx`); change it to say files come along (up to 25 MB each, counted in the org's space).
- Import report (`self.note(...)` in import.rs) names each file left as a link and why (too large / no space / download failed).

### Tests (modules/jira/tests, follow jira_import.rs / jira_api.rs fixtures and their fake Jira server)
- A fixture issue with one small attachment: after import the issue has an attachment with the same name, size and bytes; the
  description has no "Attachments in Jira" section; a second read adds nothing.
- A file over 25 MB (fake size + body) stays a site link (not api.atlassian.com) and is in the report.
- A project imported before (description with the old section, no local file): the next read brings the file and removes the section.
- Write-back on: the imported file is not sent back to Jira.
- Org quota full: the file stays a link, the import goes on.
