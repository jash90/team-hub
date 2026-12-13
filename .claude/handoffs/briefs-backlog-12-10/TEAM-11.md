# TEAM-11: a model picker like openrouter-model-picker, for every provider (one PR, web + small server bits)

Epic TEAM-7; read TEAM-11 (get_issue). Exists: `modelOptions` shows price and context (modules/agents/web/models.ts
~59), generic Picker with text filter (web/src/components/ui/picker.tsx ~24, picker-filter.ts), OpenRouter live list
(modules/agents/src/providers/openrouter.rs), z.ai (TEAM-10, #144). Check openrouter-model-picker's UX via its docs/repo
(ctx7 or GitHub) and quote what you copy.

## USER DECISION (settled)
- One picker component for EVERY provider (Anthropic, OpenAI, OpenRouter, z.ai), replacing both existing model pickers:
  AI settings (default model per provider) and the run dialog.
- Features: text search, filter by model vendor (from the id prefix / provider metadata), sort by name / cheapest /
  context size / newest (where the provider gives a date; otherwise hide that sort), price per 1M tokens in/out and
  context shown, "ceny z <date>" note + refresh button (re-fetch the list where the provider has one), an "org default"
  entry in the run dialog. Keyboard accessible. Polish copy.
- Keep server changes minimal (only what the picker needs, e.g. created date in the model list type).
Base is origin/main AFTER TEAM-10 (#144) merged.

## Tests
- Unit tests for filter/sort/vendor grouping; web tests for both places; server test for any new field.
