Verdict: approved: false (at eb8da1e) -> every finding fixed or rejected, at c846089

> [!IMPORTANT]
> Reviewed `origin/main...kanban-backlog` (27 files, 3 commits, HEAD eb8da1e), then the fixes twice (616ab4f, 58e1251); the last two commits (daa5f56, c846089) answer the second pass and were not reviewed again. Nothing sends to Jira by merely reading the split; several paths could diverge from Jira for good or send a move nobody asked for.

**Reviewed changes**: kanban board/backlog split (core, web), reading it from Jira (`placement.rs`), sending moves (`push.rs`).

## Ledger (tests in modules/jira/tests/write_back.rs unless noted)
fixed     - placement compared Jira with its previous answer, never with this side -> a move taken back in Jira, an older server or the module off diverged for good (616ab4f; a_move_taken_back_in_jira_before_the_next_read_is_followed, a_move_nothing_waits_to_send_gives_way_to_jira)
fixed     - half a backlog counted as all of it (616ab4f; half_an_answer_about_the_backlog_is_none, 7517506 a_backlog_that_changes_between_its_pages_is_not_believed)
fixed     - features Jira does not name joined the board (616ab4f; features_jira_does_not_tell_of_do_not_join_the_board)
fixed     - take_back undid a later move (616ab4f; a_refusal_does_not_take_back_a_later_move)
fixed     - there and back sent two POSTs (616ab4f; a_move_there_and_back_sends_nothing)
fixed     - a move that arrived was sent once more after another edit (616ab4f; a_move_that_arrived_is_not_sent_once_more)
fixed     - second/other board: reading stopped, sending went on (616ab4f; a_board_from_a_filter_does_not_stop_the_reading, a_board_of_another_kind_is_joined_and_no_longer_sent_to)
fixed     - last column empty; issue reaching it during the read (616ab4f; an_empty_column_at_the_end_is_not_the_last, an_issue_that_reaches_the_last_column_while_jira_is_asked_stays_where_it_is; 7517506 a_board_without_columns_is_not_believed)
fixed     - switch_off during a read was written over (616ab4f; switched_off_while_jira_is_asked_nothing_is_written_down, 7517506 ..._nothing_is_joined)
fixed     - a status sent before a board that starts over was lost (616ab4f; a_status_given_with_a_move_outlives_a_board_that_starts_over)
fixed     - "Try again" did not resend a refused move (616ab4f; a_refused_move_is_made_again_at_a_word); the fix itself could send the opposite, re-arm other refusals, or do nothing (7517506; a_word_about_a_move_*, a_move_of_an_issue_jira_says_nothing_of_*, a_problem_about_a_move_goes_with_the_split)
fixed     - move back after a lost answer was dropped (7517506; a_move_back_is_sent_where_the_first_one_may_have_arrived)
fixed     - off-board status put on the board was nowhere; orphan subtasks vanished; switching on repeated/silent (2f994a0; 3 tests in crates/hub-server/tests/core_api.rs)
fixed     - failed move after creation offered a second creation (2f994a0; web, by reading)
fixed     - dragging also cleared the sprint: POST board/7/issue then POST backlog/issue (3ce8967; found and confirmed by running, no web tests in the repo)
fixed     - LAG counted from after the listings (7517506; by reading, the clock is not injectable)
rejected  - done but unplaced issues in neither view: Jira shows the same (15 on AT's board, 5 of them done)
fixed     - trial: a finished issue in the last column went to the backlog at the first split, in no view, while Jira showed it on its board (ad3cd3f, a default: Jira says nothing and THKAN-6 shows the other case; of_the_last_column_jira_says_nothing, an_empty_column_at_the_end_is_not_the_last)
deferred  - refused move keeps the status `place` gave it: same category, equal on both sides, needs a status off the board (0 issues in AT); to do when a mirrored project has off-board statuses in use
rejected  - error between move and fields gives a conflict; stale "no step" problem: only if the board starts over (trial case B), shown to a person; trial: a move never changes the status (kanban-trial-results.md)
rejected  - move sent before type/status: a refusal is shown and can be retried; finished issues cannot be moved in the UI; trial: done issues move, a refusal is a plain 400
rejected  - `total`/features absent in a future API (RFC-127): fails safe with a visible problem; owner informed
rejected  - migration edited in place: never deployed; recovery re-split, heard() outside tx, keys() loop, -15d twice: pre-existing or asserted by tests
fixed     - second pass: a plain refusal made the placement unknown and there-and-back was sent (daa5f56; a_move_there_and_back_after_a_refusal_sends_nothing)
fixed     - second pass: after two lost answers the wrong side was guessed; retry could send the opposite; retry not in one transaction; page with a duplicate believed (c846089; what_was_moved_last_stands_where_no_answer_comes, a_word_about_a_move_never_sends_the_opposite, a_word_about_a_move_is_kept_with_the_move, a_backlog_that_lists_an_issue_twice_is_not_believed, a_word_about_a_move_is_not_about_an_older_one)
evidence  - mutation runs: every mutated guard is killed by a test except `before` in placement::pull (also at c846089; sending and LAG cover it in every path found); LAG start and the web drag have none
fixed     - third pass (two reviews of 58e1251..ad3cd3f): refused not recorded when the issue changed in flight, so "Try again" could send an older opposite move; a lost answer with a matching serial kept `known`, so a later move back was not sent; the last-column rule overrode moves after a lost answer, after switching off and on, and against the backlog's own answer; dropping `still` lost the issue-leaves-the-search guard (e554930; a_word_about_a_move_is_about_the_last_one_refused, a_move_back_after_a_lost_answer_is_sent, a_move_from_the_last_column_whose_answer_was_lost_stands, a_move_from_the_last_column_outlives_switching_off_and_on, an_issue_the_backlog_lists_stays_there_though_it_reaches_the_last_column_at_once, an_issue_that_leaves_the_search_while_jira_is_asked_stays_where_it_is; all 8 guard mutations killed)
deferred  - re-split after Jira stops and restarts the split (join): last-column issues placed in the backlog go to the board again; "Try again" replaces a newer pending move (by design since c846089)
evidence  - UI clicked on ad3cd3f with the fake Jira: split with 0 writes, buttons both ways (one POST each), drag to the backlog (POST + rank, sprint kept), refusal taken back without reload + problem + "Try again" (one POST, problem gone), close on the board (transition + rank, no move)
