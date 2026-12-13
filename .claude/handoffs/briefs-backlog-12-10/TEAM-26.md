# TEAM-26: scheduled explorations and scenario runs (one PR)

Read TEAM-26 (get_issue). The scheduler is generic and finished: two daily org slots + "run now"
(crates/hub-core/src/schedule.rs ~17 TaskSlot, ~136 ScheduleSettings), 60 s ticker
(crates/hub-app/src/services/schedule/ticker.rs ~21), the web page renders any kind's form
(web/src/views/schedule/task-dialog.tsx). The e2e module offers only `e2e.job` (modules/e2e/src/scheduled.rs ~15,
start ~75, ended ~98; dispatch modules/e2e/src/lib.rs ~360-370). `NewJob` has kind/goal/session/model/task_id
(jobs.rs ~70-98); jobs.rs ~426 calls `scheduled::ended` for every kind.

## USER DECISION (settled)
- Two new schedule kinds in the existing scheduler (no cron/weekly cadence):
  - `e2e.explore`: project, goal (≤ 2000 chars), account (TEAM-89 accounts: pick one of the project's accounts or "bez
    logowania" — same as the explore dialog), model (as the explore dialog), runner. `start` queues an explore job
    with task_id; `ended` writes a summary with the finding count (new ones) and a link to the report — not the test-
    count summary used for e2e.job.
  - `e2e.scenario`: project + a scenario picked FROM THE PROJECT'S LIST (not a typed id). TaskField options are static
    per kind today, so add a per-project dynamic options source (e.g. a field type whose options come from an endpoint
    for the chosen project) in the schedule form; keep other kinds unchanged. Thread task_id through
    `start_scenario_run` (library_test.rs ~337) and `library_scenarios::start_run` (~340). Summary: "N z M kroków
    przeszło" with a link.
- Same scope choice, same reports as manual starts; a disabled task is skipped; failures set last_error. Cost: the
  existing org monthly cap applies (unattended runs count like manual ones).
Base is origin/main AFTER TEAM-89 PR C (#141): re-check locations.

## Tests (first)
- Modelled on tests/schedule_e2e.rs with a fake runner: run now → explore job → ended → task ok with summary + link;
  scenario kind → scenario run with task_id → summary of steps; disabled task skipped; failure sets last_error; the
  options endpoint lists only the chosen project's scenarios and only for people who can read it (org isolation).
- Web test for the dynamic scenario field.
