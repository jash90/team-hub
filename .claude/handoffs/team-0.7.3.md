# TEAM-128/129/130 (+ paused TEAM-131), 2026-12-11

## Done
- TEAM-128 #195 (8c8103d): agent_bridge test no longer writes after the refusal (it caused a Linux RST, so the read got ECONNRESET).
  Proven with a temporary 200 ms server sleep: the old test fails every time, the new one passes.
- TEAM-130 #194 (8ec0a8a): desktop 0.7.3 (version in 14 files, RELEASE_NOTES, landing EN/PL). Tag desktop-v0.7.3
  on 8c8103d; the "Desktop release" run is green and the DRAFT release has 18 assets incl. latest.json.
- TEAM-129 #196 (1bf7500): on an unattended runner a diverged branch is backed up to
  refs/teamhub/backup/<branch>/<ts> (uncommitted changes go to <ts>-changes, made via a temporary index, no stash),
  then reset to origin. Desktop still refuses. runner-1 and runner-2 deployed SUCCESS.

## Open
- 0.7.3 draft: the Mac check (in-place update 0.7.2 → 0.7.3), then publish by hand. TEAM-130 stays In Progress until then.
- DONE TEAM-132 #197 (0e70ca6): `ignored_in_the_way` reads a path's folders from the top; a symlink/file folder is
  itself in the way (recorded if not indexed), nothing behind it is read. Still open, not filed (older than #197):
  a path inside a tracked submodule still refuses every run (`Pathspec … is in submodule`); skipping it would let the
  reset overwrite uncommitted submodule files without a backup, so it needs a decision. A file inside an untracked
  nested repo is not taken by `add --force` and is overwritten without a backup.
- TEAM-131 (invite to a project by e-mail) PAUSED by the user, status To Do. Server-only WIP (4 files, no UI, no tests)
  is the local commit 1343c03 in .claude/worktrees/team-131 (branch feature/TEAM-131-invite-to-project, not pushed).
  It also has to fix this: Members hides the add picker with no message when nobody else is in the org (the OTH case).
- Ideas the user asked about, not filed: assignable = project members (Jira "Assignable User"); per-space wiki permissions
  (today a space inherits its project's access; a space with no project is open to the whole org).
- Still from the earlier handoff: the PDF clone's stale branch, the main checkout's 5.9 GB target/ (not this session's).
