# TEAM-138: release sorting + version from a board card (2026-12-13)

Done: PR #203, merged as 96e8e92 (squash). Web only.
- Releases: "Sort by" (release date default = server order, name natural, start date), direction button,
  stored as `releases-sort:<KEY>`; pure module `web/src/views/releases-sort.ts`, test `web/tests/releases-sort.test.ts`.
- Releases reloads the project on entry and on issue events (`useFreshCounts`): version counts come with the
  project, which reloads by itself only on project./sprint./version. events.
- Board: `Card` moved to `web/src/views/board-card.tsx`. The card div opens the issue on click, the summary is
  the keyboard button, the version picker stops propagation (Popover is a portal: React bubbles its clicks).
  First attempt (stretched ::after overlay) hid all `title` tooltips and the PR links: do not bring it back.
- Board filter bar: board-local version filter; `FilterBar`/`IssueFilter` (shared with backlog) untouched.

Open / proposals:
- "Add issues" action in a version's panel in Releases (not done).
- Bulk select on the board with `BulkDialog` (not done: the per-card picker covers it).
- Sort label "Data startu" vs "Początek" in the version dialog: different words for the same field.

Gotchas:
- Local UI check: build on linux-desktop in Docker (`rust:1-bookworm`, volume th-cargo-registry), run with
  TEAM_HUB_BIND=0.0.0.0 TEAM_HUB_PORT=8093, ssh -L tunnel, `TEAM_HUB_API=http://127.0.0.1:8093 npx vite`.
  Write calls over curl need the `x-csrf-token` header from /api/bootstrap (`csrf`).
