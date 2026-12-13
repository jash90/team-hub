# Project archiving, deletion, empty views (2026-11-30)
- Done: PR #2 (6dc2c61, archived projects leave lists and My work), PR #3 (53a3dc0, deletion + views without a project + sidebar). Both merged; a merge deploys production.
- User decisions: do NOT delete projects in production; issues of archived projects STAY in search; archived/deleted leave the sidebar.
- Deletion: `DELETE /api/projects/{key}?confirm=KEY`, hook `Module::project_deleting`, refused while Jira write-back is on or an import runs; ids never reused (`projects.lastDeleted`).
- Deleted is gone for good, so it cannot be searched.
- Not covered by a test: NO_JOB guard in modules/jira/src/import.rs `structure()`.
- Red on main: `code_moves_the_issue_through_the_workflow`.
- Open for the user: delete of comment/work log in TeamHub -> Jira (recommended no); delete THSYNC; revoke the Jira token once pasted in chat.
- Production: write-back is off everywhere, no import started.
