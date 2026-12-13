# TEAM-39: engine and provider picker when ordering a run, with project and personal defaults (one PR)
Epic TEAM-31; read TEAM-39, docs/engines-and-providers.md, docs/agent-runs.md. Merged: TEAM-33 (runs carry engine +
provider, runners announce {engine, providers[]} — GET /api/m/agents/runners returns `engines`), TEAM-34 (personal keys
per provider), TEAM-36 (claude-code with anthropic/zai/openrouter on shared runners), TEAM-12 (model per activity),
TEAM-11/95 model picker (modules/agents/web/model-picker.tsx). TEAM-37 (codex engine) may merge during your work.
## Build
- Web run dialog (modules/agents/web/runs.tsx StartDialog, "Zleć implementację…" etc. for code runs): pick engine
  (Claude Code / Codex) and provider (only pairs some online runner of the org announces AND the person has the key for
  on shared runners), then the model (TEAM-11 picker filtered to the provider). Clear Polish reasons for disabled pairs.
- Defaults: a project default (engine+provider+model) in project settings (agents section) and a personal default in
  the person's settings; resolution order: the dialog's choice → personal default → project default → claude-code/
  anthropic/org default model. Store them (settings rows; append-only migration if a table is needed).
- Desktop UI (apps/desktop/ui/src/views): show the run's engine/provider read-only on the thread view (no picker there).
- Runners page (web/src/views/runners.tsx): show each runner's announced engines and providers.
- Server: validate the chosen pair against announced pairs and keys at create (reuse TEAM-33/34 checks).
## Tests: resolution order, invalid pair refused, defaults saved/loaded per project and person (org isolation), web
tests for the dialog and runners page, desktop UI typecheck.
