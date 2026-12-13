# TEAM-12: a provider and model per activity (one PR)

Epic TEAM-7. TEAM-8/9/10 gave four providers (Anthropic, OpenAI, OpenRouter, z.ai) with a key/address/default model each
(modules/agents/src/settings.rs) and ONE active provider per org. TEAM-11 (#147) added one model picker for every
provider (modules/agents/web/model-picker.tsx). Today the model is the run's own choice or the active provider's default
(modules/agents/src/worker.rs ~282, setup.model_for).

## USER DECISION (settled)
- Activities: every server run kind (refine, breakdown, summarize, triage, intake, custom — check the real kind list in
  code) AND explorations (e2e explore uses the org model handed to the runner — modules/e2e jobs claim `hand_model`).
- Each activity may use its own provider + model, provided the org has a key for that provider; otherwise the setting
  is refused at save (Polish message) and, if the key is later removed, the activity falls back to the org default with a
  visible note.
- Resolution order: the run's own choice → the activity's assignment → the org default (active provider + its default
  model). Cost accounting and the monthly cap use the provider actually used.
- UI: in Ustawienia → Agenci AI, a section "Model dla czynności" listing each activity with "Domyślny organizacji" or a
  provider + model (the TEAM-11 picker). Polish copy.
- Also fix TEAM-11's Pullfrog note: "Odśwież ceny" gives no feedback when throttled, when OpenRouter is down (server
  answers 200 with the cached catalog) or when another reader took the fetch — show a short message in each case.

## Tests (first)
- tests/runs.rs-style: an activity assigned to provider X runs with X's key and model; the run's own choice still wins;
  no assignment → org default; assignment to a provider without a key refused; key removed later → fallback + note;
  exploration claim hands the assigned provider/model/key; cost is recorded per provider. Web tests for the section.
