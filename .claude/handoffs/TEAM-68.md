# TEAM-68 handoff (2026-12-07) — DONE

All merged into main, issue set to Done, checkboxes ticked:
- #66 shared runner gets a one-repo installation token; #67 `gitBase` comes with the work.
- #68 GitHub tests run through the App (shared harness: crates/hub-server/tests/common/github.rs).
- #69 instance token + manual webhook removed; github migration v10 deletes `github.token`, `github.webhook_secret`.
- #70 person links GitHub account (modules/github/src/link.rs); `App::user_token`; migration v11 clears typed `github_login`, unique index.
- #71 poller only when webhooks fall silent (`needs_poll`, SAFETY_WINDOW 6 h, QUIET_POLL_AFTER 540 s); ETag cache and rate limits in `GithubClient::send` (`TokenIdentity`, `held_by`).
- #72 PRs opened with the requester's user token only when their own runner holds the run (`App::run_requester`); personal runner of the requester gets their token, any other runner a one-repo installation token; runner `GITHUB_TOKEN` and personal key `github_token` gone.

Known leftovers (not blocking):
- No UI edits `apiUrl` any more (GHES); API and manifest flow still set it.
- Old manual-webhook rows stay in `gh_delivery` history.
- Pullfrog noted a small docs gap on #72 (requester-only PR authorship wording).
- ETag cache and rate-limit state are in memory, lost on restart.

Gotchas:
- No server test CI: only desktop-check (desktop paths) + Pullfrog. Run hub-server tests locally.
- Mac disk was at 99% (22 GiB free after cleanup); something else fills it.

Next: TEAM-61 -> 62 -> 63 -> 64 (plan: ~/.claude/plans/sprawd-dok-adnie-zadania-na-clever-umbrella-*.md).
