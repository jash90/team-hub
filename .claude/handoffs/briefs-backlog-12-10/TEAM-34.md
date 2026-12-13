# TEAM-34: personal keys for every provider, and the claim carries credentials only for the run's provider (one PR)

Epic TEAM-31; read TEAM-34, docs/engines-and-providers.md (build order section) and TEAM-33 (#156, merged: runs carry
engine + provider). Today: MODEL_KEY = "anthropic_api_key" (modules/agents/src/runs.rs ~695); shared-runner check
~773/~861; credentials() returns only anthropicApiKey (~914-921); personal key names declared modules/agents/src/lib.rs
~212; web check hard-coded to anthropic_api_key (modules/agents/web/runs.tsx ~1182). Re-check line numbers on main.
## Build
- Personal keys (Settings → My keys) for every provider team-hub knows: Anthropic, OpenAI, OpenRouter, z.ai (write-only,
  masked, sealed like today's key).
- On a shared runner, a run needs the requester's personal key FOR THE RUN'S PROVIDER; without it the run is refused at
  create (and at claim) with a Polish hint naming the provider and where to set the key.
- The claim's credentials contain ONLY the run's provider key (+ base URL if the provider has one), under a
  provider-neutral shape (e.g. { provider, apiKey, baseUrl }) while keeping the old `anthropicApiKey` field for old
  runners when the provider is anthropic. Never send other providers' keys.
- Runner (apps/desktop/core): read the new credentials shape; pass the key/url to the helper env exactly as today for
  anthropic (TEAM-36 will map other providers for Claude Code; do not do that here).
- Docs (docs/agent-runs.md, docs/runners.md), audit of key use as today.
## Tests (first): claim gives only the run's provider key; missing key → refusal with hint; old runner gets
anthropicApiKey; keys never returned by any GET; web check uses the run's provider.
