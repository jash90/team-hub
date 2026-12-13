# Trial on real Jira, 2026-12-01 (THKAN, team-managed kanban, board 440; created by the server account with the owner's yes)

Board: To Do | In Progress | In Review | Done (last). Backlog enabled through PUT board/440/features, sprints off.

| case | HTTP | listed after | status before -> after | history | updated changed |
|---|---|---|---|---|---|
| A backlog->board, To Do | 204 | 8 s | To Do -> To Do | 0 | False |
| B backlog->board, In Progress | 204 | 7 s | In Progress -> In Progress | 0 | False |
| B2 backlog->board, In Review | 204 | 7 s | In Review -> In Review | 0 | False |
| C board->backlog, In Progress | 200 | 7 s | In Progress -> In Progress | 0 | False |
| D board again, already there, In Review | 204 | 1 s | In Review -> In Review | 0 | False |
| D2 backlog again, already there, To Do | 200 | 2 s | To Do -> To Do | 0 | False |
| E backlog->board, then status In Progress | 204 | 8 s | To Do -> In Progress | 1 | True |
| F board->backlog, Done (last column) | 200 | None s | Done -> Done | 0 | False |
| F2 board, Done, hidden from the backlog listing | 204 | 1 s | Done -> Done | 0 | False |
| C2 board->backlog->board, In Progress | 204 | 7 s | In Progress -> In Progress | 0 | False |
| H unknown key / known+unknown | 400, errors map; nothing of the request is done | | | | |

Findings:
- A move changes no status, adds no history entry and does not change `updated`, either way, also for an issue already where it is sent.
- Listings (backlog, search) follow in 7-8 s, well within LAG_MINUTES = 2.
- board POST answers 204, backlog POST 200; a refusal is 400 with `errors: {KEY: reason}` (not 207).
- New issues land in the backlog; a status change does not move an issue between board and backlog.
- Both backlog APIs (old agile/1.0 and new software/1.0, which has isLast and no total) leave out the last column. board/{id}/issue lists everything.
- E (move, then transition): only the transition is in the history; status kept.

Through TeamHub (branch c846089, fresh data, only THKAN imported, proxy letting writes reach THKAN only; 0 blocked):
1 first round: split after 60 s, 0 writes, 0 differences | 2 two moves: one POST each, 0 differences | 3 move + status: POST then transition, status right
4 there and back: 0 writes | 5 moves made in Jira: here after 241 s, 0 writes back | 6 created here and put on the board: in Jira and on its board in 6 s
Last column: Jira's UI shows THKAN-7 (Done) on the board and THKAN-6 (Done, moved to the backlog in case F) nowhere: its backlog hides finished issues too.
No field tells them apart (agile and platform issue GET, properties: only the rank differs); backlog?jql=status=Done is empty.
On c846089 both went to the backlog here (in no view). Fix ad3cd3f: an unplaced last-column issue goes on the board, a placed one stays.
Rerun on ad3cd3f (fresh data): first round 0 writes, THKAN-6 and THKAN-7 on the board here (THKAN-6 is the one known difference);
THKAN-3 closed to Done from Jira's backlog: here after 303 s, stays in the backlog, 0 writes, 0 blocked.
Rerun on e554930 (only the first split guesses): first round 0 writes; THKAN-3 and THKAN-6 (done, hidden in Jira's backlog) on the board here, the rest equal.
Left in Jira: project THKAN with 11 issues (+THKAN-11 made by TeamHub). Not deleted (moving it to the trash is the owner's call).
