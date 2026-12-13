# TEAM-99: runner provider address check without the userinfo bypass, and the server is told the model actually used (one PR)
Read TEAM-99. 1) apps/desktop/core/src/providers.rs `sendable` (~126-131): replace the prefix check with URL parsing;
https required except for loopback hosts compared by parsed host (127.0.0.1/::1/localhost), refuse userinfo
(`http://localhost@evil.example/`), refuse other schemes. 2) threads.rs `launch` (~356) rewrites only `start.model`; for
z.ai/OpenRouter (and Codex if relevant) report the mapped model back to the server so the run records the model that
was really used. Tests: userinfo/odd URLs refused, legit ones accepted; reported model equals the mapped one.
