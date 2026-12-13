# Organizations, registration, GitHub App, notifications: pointer (2026-12-05)

The plans live in two Claude Docs; they are the source of truth. This note only points to them.

- Registration + organizations (each org = a separate company), 9 PRs, hardening first,
  registration last: https://claude.ai/artifact/WrWCZArUJP3xYWuv2tFjEV
- GitHub App, repositories and branches, Resend e-mail notifications, 6 PRs:
  https://claude.ai/artifact/5TWwqndAWUpecmfLhcrJ4N

## Decisions (user)
- Registering creates a new org; registrant is its admin. Full isolation. One account in many orgs
  (switcher). Project/issue keys unique per org. Existing data -> org 1.
- Mail: one platform sender through Resend (like Jira). GitHub: one GitHub App per instance,
  installed by each org; tokens are not moved into org settings.

## State
- PR #26 (open registration into the shared space): CI green, Pullfrog P1 (no off switch,
  exposure of open projects). NOT to be merged; reworked as PR 9 of the registration plan.
- Its "capitals cannot sign in" claim was wrong (`email` is COLLATE NOCASE); PR text corrected.
- Verified in code 2026-12-04/05: admin changes any account's e-mail and password
  (users.rs:144, :183 - current password checked only for own account); AI tools get every
  active user (agents/names.rs:180); linked issues shown without access check (issues/links.rs:16).

## Next
- PR 1 of the registration plan (hardening) needs none of the open decisions. Start it in a
  fresh session.
