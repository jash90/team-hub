# Handoff: desktop window variant F (app links in the tracker's sidebar), 2026-11-13

Owner approved variant F of https://claude.ai/artifact/SbhojcgAdj6MpDk9LRrsjn (source:
scratchpad file shell-layout-variants.html of session 59b2bb04). Nothing is built. Branch
`desktop-sidebar-nav` exists off main (0427b3a), no commits. Do NOT push main (deploys production).

## Goal
No app bar, no left panel. Tracker's sidebar gets a section "Ten komputer" with four plain links
(Do decyzji + count, Wątki, Repozytoria, Ustawienia aplikacji), rendered only inside the app. Each
opens a full-width local view (drawn in the artifact: decisions with diff stat and buttons, threads
table with filters, thread page, repositories table).

## The unproven part: spike this first (about an hour, in `npm run dev`)
Sidebar is in webview `web`, views are in `main`; `web` is stacked above `main`. Plan: while a local
view shows, shrink `web` to a 232px strip (useWebSlot on a sidebar-wide slot) and draw the view right of it.
1. Strip width trips `@media (max-width: 760px)` (web/src/styles.css:3048) -> exempt via an attribute
   the app sets by eval (html[data-desk-strip]), keep 56px when the window itself is narrow.
2. Router clicks in the strip are invisible to on_navigation -> in strip mode the web's nav click also
   hits `/desktop/view/tracker` (cancelled by the shell, emits openView) so the app widens `web` again.
3. App -> web by eval, as web_set does (stage.rs:272): one CustomEvent with active view, counts from
   the local core, strip flag. Web fires `/desktop/view/ready` on load; the app answers with the state.
4. Check no flicker / lost scroll on switching, and the macOS title-bar offset (title_bar in stage.rs).
If it needs more than an exact-match whitelist of `/desktop/view/<name>` links: stop and tell the owner;
fallback is variant A (app-owned sidebar), which has different costs than the ones he approved.

## Decisions already taken (keep)
- Links: same origin, no query/fragment, exact names (tracker, ready, decisions, threads, repos, settings),
  navigation only. Extend thread_link + its unit test (stage.rs:69, :556); capabilities untouched; README:180-190.
- Version skew: gate the web section on a new injected field (e.g. `views`), not on `version`: released
  0.3.0 must not see links that 404. New app + old server, and offline: one minimal local nav with the same
  four links, shown until `ready` arrives.
- Theme/language: app stays the owner (Ustawienia aplikacji, web_set); hide the tracker's theme switch in-app.
- Collapse button of the tracker sidebar is replaced in-app by back/forward/reload.
- F drops the right-hand "Moja praca" column (WorkQueue) and the bar's search: tell the owner, not shown in the drawing.
- Every new t('...') gets Polish; web has no completeness check (add by hand), desktop has `npm run i18n`.
- English identifiers, no AI attribution, no PR/push/tag without asking. Click it through in the dev app
  (busy, empty, offline, resize) before calling it done; Linux GTK path and Windows will be unrun: say so.
