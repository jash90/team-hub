# TEAM-36: the Claude Code helper runs with another provider's key and address (one PR, mostly apps/desktop)

Epic TEAM-31; read TEAM-36 and docs/engines-and-providers.md (TEAM-32 table: Claude Code supports Anthropic, z.ai
(Standard API key, Anthropic-compatible endpoint https://api.z.ai/api/anthropic) and OpenRouter (anthropic/* models via
https://openrouter.ai/api); not OpenAI). TEAM-34 (merged before you start) hands the runner `modelKey: {provider, apiKey,
baseUrl?}` and today a runner passes only an Anthropic key (`model_key_of` in apps/desktop/core/src/app.rs) and a shared
runner announces only claude-code with anthropic.
## Build
- Runner: for engine claude-code, map modelKey per provider into the helper env per the doc (verify env names against
  current Claude Code docs with ctx7 and quote them): anthropic → ANTHROPIC_API_KEY; zai → ANTHROPIC_AUTH_TOKEN (or
  _API_KEY, per docs) + ANTHROPIC_BASE_URL=https://api.z.ai/api/anthropic; openrouter → per OpenRouter's Claude Code
  guide (ANTHROPIC_BASE_URL=https://openrouter.ai/api, token, and ANTHROPIC_API_KEY empty if required). The base URL is
  set PER RUN, never inherited from the runner's own env for these providers.
- Model ids: Claude Code gets the run's model; map Claude aliases for z.ai (GLM models via ANTHROPIC_DEFAULT_*_MODEL if
  the docs say so) and OpenRouter (anthropic/* ids); the thread's MAIN model must be mapped too (TEAM-32 review finding).
- Shared and desktop runners announce (claude-code, anthropic|zai|openrouter) pairs; the server already matches pairs
  (TEAM-33/34).
- Confinement: env still built from nothing + only these vars (TEAM-41 suite must pass; add a case that the z.ai/
  openrouter key never reaches the agent's shell env beyond what Claude Code itself needs, or document why it must).
- Docs: docs/runners.md, docs/engines-and-providers.md status column.
## Tests: per-provider env mapping unit tests; integration with the fake agent reading its env; old server without
modelKey still works with anthropicApiKey; TEAM-41 suite green.
