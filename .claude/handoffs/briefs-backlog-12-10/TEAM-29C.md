# TEAM-29 PR C: exploration metrics per run and a trend per project, with stale known paths marked (one PR)

Ticket TEAM-29 (PR A #143 MCP tools, PR B #157 brief from earlier runs are merged; modules/e2e/src/explorations.rs,
brief.rs). ## USER DECISION (settled)
- Per exploration run: steps, duration, cost (the model cost already recorded for the job), new findings vs repeated
  ones (a finding is "repeated" when the same normalized title+path was found in an earlier run of the project — reuse
  brief.rs known_findings normalization).
- Trend on the project's Testy page: last N explorations as a small chart/table (steps, duration, cost, new/repeated);
  Polish copy; follow the repo's existing chart/table components (no new chart library unless one exists already).
- Stale known paths: a library step whose last use in a scenario run or exploration failed is marked "nieaktualny" in
  the library and in the brief (brief tells the agent the path may be broken). Clear the mark on the next success.
- MCP: add the metrics to list_explorations / get_exploration output.
## Tests: metrics computed from fixture runs (new vs repeated), trend endpoint ordering/limit/org isolation, stale mark
set and cleared, brief marks stale steps, web tests.
