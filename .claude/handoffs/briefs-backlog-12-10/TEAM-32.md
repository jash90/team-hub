# TEAM-32: research — engine × provider table with a supported/not decision (doc-only PR)

Epic TEAM-31 (code runs with a choice of agent engine — Claude Code, Codex, own API loop — and model provider —
Anthropic, z.ai, OpenRouter, OpenAI). Read TEAM-31 and TEAM-32..41 (get_issue) for the questions. Settled: TEAM-7 first
(provider layer), TEAM-31 builds on it; Codex: a person's own Codex login on desktop only, the shared runner uses the
personal OpenAI key.

Today: runs on runners use the Claude Agent SDK helper (sidecar/src/main.ts ~68-105, confine.ts, hub-tools.ts), protocol
apps/desktop/core/src/protocol.rs ~43-127, key variable fixed to ANTHROPIC_API_KEY (apps/desktop/core/src/policy.rs ~78),
ANTHROPIC_BASE_URL only from a headless runner's own env (~89), desktop models a fixed Claude list (config.rs ~11-12).

## Deliver
docs/engines-and-providers.md with, for each pair (3 engines × 4 providers = 12):
- headless/non-interactive invocation; how the key and base URL are passed; file-system and network confinement
  available; how the team-hub `propose_*` tools are given (MCP / custom tools); session resume; known limits;
- decision: supported / not / later, with evidence (doc URLs fetched now via npx -y ctx7@latest docs ... or official
  docs; quote them). Never decide from memory.
- Specifically settle: does Claude Code (Agent SDK) work against z.ai's and OpenRouter's Anthropic-compatible endpoints
  with tools; Codex CLI headless mode (`codex exec`), sandbox modes, MCP support, resume, OpenAI key vs ChatGPT login
  files on disk; whether OpenAI models through Claude Code are possible at all.
- End with: the build order for TEAM-33..41 matched to the code (file:line), and a recommendation whether TEAM-38 (own
  API loop) is needed or can be closed because Claude Code + Codex cover every provider.
No code changes. Rust/web gates are not needed for a doc-only diff (say so); the doc must render as plain Markdown.
