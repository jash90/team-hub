# TEAM-26 follow-up: a scheduled exploration must start exactly like one from the Testy page (one PR)

Prod check of #151 (66d4652) on project PDF (app-URL-only project; its Kod page says "Nie podłączono repozytorium"):
- Scheduled task kind "Eksploruj aplikację", "Uruchom teraz" → job #34 failed at once: "Żadna instalacja aplikacji
  GitHub nie sięga do Raccoon-Software/pdf-organizer w tym projekcie, więc runner nie ma czym go sklonować…".
  Job #34 shows Repozytorium "Raccoon-Software/pdf-organizer main" and Model "własny model zestawu".
- Job #28, started from the Testy page explore dialog on the same project, shows "Brak: aplikację otwiera własny
  zestaw team-hub" and "claude-sonnet-5-5, z kluczem organizacji" — that is the correct behaviour.
So `modules/e2e/src/scheduled.rs` (e2e.explore start) builds the job differently from the dialog's route: it picks a
repository (probably a stale e2e settings/suite default or a repo lookup) instead of team-hub's own suite for a project
without a connected repo, and it does not hand the organization's model.

## Fix
- Make the scheduled start call the SAME function/path the explore dialog route uses to create an explore job (repo or
  team-hub's own suite chosen the same way, org model + key handed the same way, account, runner), so the two cannot
  drift again. Check the e2e.scenario kind for the same drift (scenario runs started from the library vs the schedule).
- Find where "Raccoon-Software/pdf-organizer" came from for PDF (settings row? leftover from THSYNC?) and say so in the
  PR body; do not change prod data.
## Tests (first)
- A project with only an app URL and no repo: a scheduled explore (run now) creates a job identical in suite/repo, model
  handling and account to one created through the dialog route (compare the stored job fields), and does not fail at
  claim; same for a project WITH a repo. Same parity test for e2e.scenario.
