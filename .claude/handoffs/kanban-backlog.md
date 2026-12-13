# Kanban backlog/board split (branch kanban-backlog, worktree ../team-hub-kanban-backlog, NOT pushed)
MERGED 2026-12-01 11:39 UTC as PR #8 (squash 4b94cc1); Railway deploy SUCCESS on all 3 services, server up 11:41:37, no WARN/ERROR/500 in the first minutes. Worktree and local branch removed; remote branch kanban-backlog kept. Pullfrog reviewed e554930 (3 findings fixed in 7179189); 7179189 and 456a5b9 were NOT seen by Pullfrog (weekly limit until 2026-12-05), reviewfrog instead (1 finding fixed in 456a5b9). THKAN still in Jira (owner said keep). Open: how AT looks after the split (not checked, needs owner session).
State 2026-12-01: HEAD e554930, 12 local commits over origin/main a448a57, tree clean. 1074 tests pass (full run), web build green. demo_languages is flaky under load (order of two pulls; failed twice in full runs before, passes alone).
Waiting for the owner, separately (a bare "continue" is no yes): THKAN to trash, push (public repo), PR, merge (= deploy). Never write to AT in Jira.
Evidence: jira-evidence/kanban-review.md, kanban-trial-results.md, scripts trial.py/setup.py/cases.py/hub_real*.py.
Facts (read only):
- Production: AT kanban, write-back ON, no conflicts/problems; DEVOPS write-back OFF; THSYNC scrum, ON.
- AT has one board, 67, simple, backlog ENABLED, sprints DISABLED -> it splits by itself about 1 min after a deploy, with nobody clicking.
- Rust client with the server account (before the fixes): 460 listed, 438 waiting (= total), 15 standard on the board (10 open, 5 done). Board here goes from ~392 cards to ~15. Fixed client at c846089, GET only, 2026-12-01: same result (backlog Ok(true), sprints Ok(false), waiting Ok(438), 460 listed twice, 22 not waiting).
- GET board backlog: 500 in Polish, 200 with Accept-Language: en + X-Force-Accept-Language: true; has total, no isLast; marked deprecated (RFC-127).
- The backlog endpoint says nothing of the last column (AT "Odrzucone"); no field tells (THKAN-6 in Jira's backlog vs THKAN-7 on its board: only the rank differs). ad3cd3f+e554930: only the FIRST split puts last-column issues the backlog did not list on the board (a default); later they stay put.
Rules now in code: Jira wins unless a move waits or was sent < 2 min ago (jira_issue.placed_at); a lost answer makes known NULL;
 jira_issue.refused keeps where a refused move was to go (for "Try again");
 moves go before fields; backlog all-or-nothing; no switch "read the split, do not send moves" exists (env, settings, schema checked).
Run by hand with fake Jira: both ways by button and drag, refusal + "Try again", changes in Jira, sprint project, rollback to main and back (real main binary, on the last commit; browser clicks were on 616ab4f).
Real-Jira trial done 2026-12-01 on THKAN (jira-evidence/kanban-trial-results.md): moves change no status/history/updated, lag 7-8 s, refusal = 400; TeamHub end to end: 0 differences except done issues Jira keeps hidden in its backlog (THKAN-3, THKAN-6: on the board here). THKAN still exists in Jira (12 issues incl. THKAN-11).
Gotcha: never build main into this worktree's target (cargo mixed the two: kanbanBacklog showed up in a "main" binary).
Fake: `fake_jira -- 8195 cloud 0 kanban`.
Recommendation: push + draft PR; merge after telling the team AT's board shrinks to ~15. Owner decides: keep ad3cd3f (last column -> board), THKAN to trash.
