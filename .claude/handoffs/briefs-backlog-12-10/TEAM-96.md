# TEAM-96: Tests settings refuse a repository no GitHub App installation reaches (one PR)

Read TEAM-96. `repo_to_test()` (modules/e2e/src/types.rs ~604) prefers the repo saved in Tests settings over the
project's connected repo; jobs::create (jobs.rs ~192) puts it on the job; at claim, credentials() (~646-656) finds no
installation token and ends the job. The only writer is the Tests settings save (settings.rs ~812, form
modules/e2e/web/settings.tsx ~271-273). On prod, PDF had "Raccoon-Software/pdf-organizer" saved while no repo was
connected → every exploration failed.

## USER DECISION (settled): validate at save
- Saving Tests settings with a non-empty "Repozytorium" that no GitHub App installation of the project's organization
  reaches is refused (400) with a Polish message naming the fix: connect the repository in the project's GitHub settings
  or leave the field empty. Reuse the existing "which installation reaches owner/name" lookup the claim uses
  (repository_token / the github module's installation lookup) instead of a new one; no network call if the code can
  decide from stored installations (check how it decides today).
- An empty field and the project's own connected repo keep working. Existing saved values are not touched; the settings
  page shows the existing "repository is not connected" warning (it exists — keep it) .
- Desktop/personal runners that use a person's own token: check whether a repo reachable only through a person's token
  is a valid setup today; if yes, do not refuse it — only warn. Say what you found in the PR body.
## Tests (first)
- Save with an unreachable repo → 400 + message; with a reachable repo (installation fixture) → saved; empty → saved;
  the form shows the server message (web test).
