# TEAM-100: Codex on the desktop runs with the person's own Codex (ChatGPT) login (one PR, apps/desktop)
Read TEAM-100, TEAM-37 and docs/engines-and-providers.md (Codex: ChatGPT login stores auth files under CODEX_HOME,
verify the current file names and the login flow with ctx7 /openai/codex and quote them). TEAM-37 (#165) codex helper:
sidecar codex engine, key as CODEX_API_KEY, per-thread CODEX_HOME (empty dir) in apps/desktop/core.
## USER DECISION (settled)
- Desktop only. The person signs in to Codex once (the app can run `codex login` in a dedicated, app-owned CODEX_HOME
  under the app's data dir with 0700/0600 perms, or detect ~/.codex auth — prefer the app-owned home so the login is the
  person's but never shared with other tools; say which you chose and why).
- Each thread gets its own CODEX_HOME (0600 files) with ONLY the login/auth files copied in at thread start; wiped when
  the thread ends (also on crash/next start cleanup). No config, MCP servers or history from the person's home.
- The desktop runner announces codex "with login" separately (e.g. provider "openai-login" or an announcement flag — fit
  TEAM-33's {engine, providers} shape and the server's pair matching; a run asks for it explicitly). Shared runners
  never announce it and never get login files.
- UI (desktop): a "Zaloguj do Codex" action and status in settings; Polish copy.
- TEAM-41 suite: the codex-with-login variant must not leak the auth files outside the thread's CODEX_HOME.
## Tests: thread home contains only auth files, 0600, wiped after; login status; announcement; server accepts/routes the
pair only to that desktop runner; suite line.
