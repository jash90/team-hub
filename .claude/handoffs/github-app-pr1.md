# Handoff: GitHub App (PR 1 of the GitHub plan) → organizations next

## Done
- PR #27 (branch `feat/github-app`): one GitHub App per instance; events, sync, branches, PRs via installation tokens.
  Legacy webhook + instance token kept in server, hidden in UI (`SHOW_LEGACY_ACCESS` in modules/github/web/index.tsx).
- Self-review (3 reviewfrog agents + React review) fixes applied; 119 tests green; mutation-checked guards.
- Verified on real GitHub via cloudflared tunnel: manifest registration, claim on org Raccoon-Software, sync with
  installation token, live push/pull_request/check_suite deliveries.
- Org plan updated with user decisions (2026-12-05): roles admin (platform) / owner / user; after signup create org
  (→ owner) or request to join with owner's code/link, any owner approves; multi-org per person; many owners.
  File: ~/Downloads/team-hub organizacje (multi-tenant) — plan.md (backup in session scratchpad).

## Open
- PR #27: wait for CI + Pullfrog (`pr-wait 27 --repo jash90/team-hub`), fix findings, merge only when user says.
- Test instance still running: team-hub on 127.0.0.1:8091 + quick tunnel
  https://picks-priority-compatibility-strain.trycloudflare.com (pids in scratchpad hub-try/*.pid). Stop both and ask
  the user to uninstall/delete the test app "team-hub (picks-priority-compatib)" on GitHub.
- Test app was registered before `repository` was in the manifest: enable the Repository event on GitHub if reused.
- Next task (new session): org plan PR 1 (account hardening) — independent of open questions.
- Follow-ups: tighten installation claim (must manage, not just see) before org PR 9; reclaim unclaimed installation
  without reinstall; rename connected gh_repo on `repository renamed`; runner/e2e tokens via installation (GitHub PR 4).

## Gotchas
- Main is not rustfmt-clean: never run `cargo fmt` workspace-wide; format only touched files.
- GithubClient retries 5xx 3×; stand-in failures in tests must exceed that.
- Delivery-log texts must go through `Ingested::ignored/noted` so `npm run check:messages` sees them.
