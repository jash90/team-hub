# TEAM-29 PR B: the next exploration starts with what earlier ones learned (one PR)

Ticket TEAM-29. PR A (#143) added MCP tools list_explorations/get_exploration (modules/e2e/src/explorations.rs) — reuse
its queries. Today an exploration gets only the goal + account (apps/desktop/core/src/jobs.rs explore_arguments and the
generated e2e config `team_hub_config`). TEAM-88 (#150, may merge before you) adds a fixed file-chooser hint to the
claimed goal — do not collide with it.

## USER DECISION (settled)
- Content of the brief: (a) titles of the project's library steps (known paths, e.g. login per account) and (b) the
  project's known findings (title + path, latest N, deduped) with the instruction not to report them again unless their
  behaviour changed. Bounded size (pick a budget, e.g. ≤ 4000 chars, newest/most relevant first; say what is dropped).
- Delivered as AGENT INSTRUCTIONS in the e2e config team-hub generates for the runner (persona / instructions field of
  e2e's config — verify the field name in the installed e2e package docs/dist under e2e/node_modules/e2e and quote it),
  NOT appended to the goal. The person's goal stays clean.
- The brief is stored with the job, shown in the exploration report ("Wiedza z poprzednich przebiegów"), and the explore
  dialog (and the TEAM-26 schedule form if merged) has a checkbox "Bez wiedzy z poprzednich przebiegów" (default: with).
- Secrets: redact with the library Redactor (never a secret value or password in the brief).
- Runner side: the runner must pass the brief into the generated config (server claim carries it). Old runners that do
  not know the field must still run explorations (field optional).

## Tests (first)
- Brief built from fixture runs: includes library step titles and known findings, respects the size budget, excludes
  other projects/orgs, redacts secrets; opt-out gives no brief; claim carries it; desktop runner writes it into the
  config (apps/desktop/core/tests/jobs.rs style); report shows it; web test for the checkbox.

## Also fix (Pullfrog's note on TEAM-88 #150)
TEAM-88 put the file-chooser hint for composed scenarios into the generated test's `agentContext`. e2e 0.26.1
docs/agents.mdx: "Keep instructions out of `agentContext`: it reaches the judges too." The documented place for
instructions to the acting agent is `agents.<name>.system` (read only by the act loop). Since this PR adds agent
instructions to the generated config anyway, move the scenario hint there too (and put the exploration brief there),
keeping TEAM-88's tests green (hint reaches the acting agent, never step titles/results/judges).
