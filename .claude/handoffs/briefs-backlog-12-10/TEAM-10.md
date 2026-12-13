# TEAM-10: z.ai as an AI provider (one PR)

Epic TEAM-7. TEAM-8 (OpenRouter + model list, #123) and TEAM-9 (OpenAI, #119) are merged; the provider layer was built
for "one more entry": modules/agents/src/providers/mod.rs (`Wire` ~101, dialect differences ~110, provider list ~227,
`ModelClient` ~370), chat.rs (Chat Completions client; comment ~5), openrouter.rs (live model list), settings.rs (one
active provider per org `agents:provider` ~18, key/address/default model per provider), modules/agents/README.md ~245.
Tests currently assert z.ai does NOT exist (tests/providers.rs ~765, ~1118): flip them.

## Build
- `AgentProvider::Zai` + provider-list entry using the OpenAI-compatible Chat Completions wire. Verify against z.ai's
  CURRENT docs (npx -y ctx7@latest library "Z.ai" "..." then docs; or the official docs site) and quote the URLs in the
  PR body: the default base URL (expected https://api.z.ai/api/paas/v4), auth header, tool calling support, the model
  ids to offer, and whether a model-list endpoint exists. The address stays editable so the GLM Coding Plan endpoint
  (expected https://api.z.ai/api/coding/paas/v4) can be set — mention it in the settings hint.
- Model list: fetched from the provider if it has a list endpoint, else a fixed list of current GLM models with tool
  support. Prices per model for the org monthly cap, the same way the other entries carry them (check how a model with
  unknown price is treated and keep that behaviour).
- Settings card in the web (modules/agents/web: settings + `hasCatalog` in models.ts ~5), Polish strings in pl.ts, docs.
- Explorations must work with every provider (TEAM-27 decision): check apps/desktop/core/src/jobs.rs ~422 (non-Messages
  providers go through @ai-sdk/openai-compatible) handles z.ai's base URL and key; add a test there if it branches per
  provider.
- Keys are write-only and never returned (same as other providers).

## Tests (first)
- Flipped tests in tests/providers.rs against a fake z.ai endpoint: tool round-trip, cost accounting, key never returned,
  401 and 429 handling, model list (fetched or fixed). Web test (tests/web/providers.test.ts) for the card.
