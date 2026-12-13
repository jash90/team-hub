# TEAM-95: model picker UX fixes (one PR, mostly web)

Read TEAM-95 and its comment (get_issue). Component: modules/agents/web/model-picker.tsx (TEAM-11 #147, TEAM-12 #153
added defaultLabel, refresh note, role=status region). Prod check on OpenRouter (386 models) found:
1. On open the picker scrolls to the current model and the search / vendor filter / sort / refresh controls scroll out
   of view; there are two nested scrollbars. Fix: controls fixed at the top of the panel, ONE scrolling list below
   (scroll only the list to the current model).
2. Highlighted (keyboard) row hard to see: clear visible highlight with sufficient contrast (use existing design tokens
   in web/src styles; check both themes if the app has dark mode).
3. Vendor filter shows "Meta (11)" and "Meta (5)" (ids meta / meta-llama): merge known aliases under one vendor (small
   alias map; keep it data-driven and tested).
4. Seen once: with the Google filter on, Enter closed the picker without picking and a red toast flashed. Check Enter
   when the highlighted row is filtered out / no row highlighted: must pick the first visible row or do nothing, never
   error.
5. (TEAM-12 Pullfrog note) After OpenRouter could not be reached, a second "Odśwież ceny" within 60 s says "throttled":
   it must say the catalog could not be fetched (server modules/agents/src/providers/openrouter.rs refresh/Got::Kept
   after a failed fetch — keep the 1-minute throttle).
## Tests: web tests for 1 (structure: controls outside the scroll container), 3, 4, and a server test for 5.
