# Follow-ups found by the review-notes sweep (E2E-PERF) — fix each with a test that fails without the fix; say why if one does not hold

## Exploration claim parses up to 20 whole exploration records inside the claim write transaction
PR #157 (TEAM-29), modules/e2e/src/brief.rs:83-87, called from modules/e2e/src/jobs.rs:866 with the claim `tx`. `brief::for_project` selects the whole `e2e_run.explore` column (up to 2 MB per record) for up to 20 runs and runs serde_json::from_str on each while the claim's write lock is held. Only `$.findings` is used. Why it matters: in a project with large reports, every exploration claim can deserialize tens of MB under the SQLite write lock, which stalls other writers. PR #161 already uses `json_extract(r.explore,'$.findings')` in metrics.rs, but brief.rs was never changed. Suggested ticket: 'Exploration brief reads only $.findings (json_extract) instead of whole exploration records under the claim transaction'.

Evidence: PR 157 review 2026-12-10T10:54 Non-blocking; main brief.rs:83 `SELECT r.explore FROM e2e_run r ... LIMIT ?2`, brief.rs:87 from_str on each; jobs.rs:866 `crate::brief::for_project(app, tx, project_id)`; TEAM-29 comments do not mention it; no other ticket covers it.

## Exploration list and trend re-scan every exploration of the project on each load and live event
PR #161 (TEAM-29), modules/e2e/src/metrics.rs:86-97. `project_findings` loads `$.findings` for all of the project's explorations with no limit, then redacts and lowercases each title and path. The Tests page asks for the list and the trend together, and both reload on every non-quiet e2e.* live event. Why it matters: the cost grows with project history, at two full scans per page load or refresh. Suggested ticket: 'Exploration metrics: cache new/repeated finding classification per project, or store each finding's first-seen run at ingest'.

Evidence: PR 161 review 2026-12-10T13:41 Non-blocking; the post-review commit b09d1f3 added no cache or limit; main metrics.rs:91-92 selects all exploration runs of the project; TEAM-29 comments do not mention it.

## Step-library duplicate scoring costs about 10x more CPU per request, and the note was waived without a ticket
PR #149 (TEAM-93), modules/e2e/src/library.rs:217 (`Boilerplate::without`) and :1016 (`similar_steps`). Each library-step/candidate pair builds four new HashSets, and candidates are also compared with each other (about n^2/2 pairs). At the caps (1000 steps × 200 candidates × 2000-character texts) one request costs roughly 10x the CPU of the old version on a blocking thread, and any project viewer can call it. Pullfrog suggested precomputing per text so pairs need no allocation. Why it matters: one request near the caps ties up a blocking thread. The TEAM-93 merge comment explicitly waived it ('fine for current library sizes'), so it is acknowledged but not tracked. Suggested ticket: 'Step library similarity: precompute boilerplate token classes per text so scoring a pair allocates nothing'.

Evidence: PR 149 review 2026-12-10T07:50 Non-blocking; main library.rs:217 `fn without` still returns new HashSets per pair; TEAM-93 comment 07:57 waives it.

