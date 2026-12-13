# TEAM-29 PR A: MCP read tools for explorations (one PR)

Ticket TEAM-29 (next agent passes use knowledge from earlier reports and paths). This PR is only its first part, agreed in
TEAM-28: "MCP read tools for reports move to TEAM-29". Later PRs (not here): a brief from earlier runs handed to the next
exploration; metrics/trend.

Today the e2e module offers MCP tools `get_issue_tests` and `list_failing_tests` (modules/e2e/src/lib.rs ~315-342).
Exploration data: `e2e_run.explore` (report JSON: goal, steps, findings), findings with the issue created from them
(`e2e_finding_issue`), library steps saved from a run (modules/e2e/src/library.rs, schema.rs ~438-520), accounts.

## Build
- `list_explorations` (project key, optional limit ≤ 50, newest first): run id, job id, started/finished, status, goal,
  account used (name only), step count, finding count, how many findings already have an issue.
- `get_exploration` (project key + run id): goal, account name, status, steps (title/outcome), findings (title, severity,
  description, linked issue key if any), library steps saved from this run (titles + ids).
- Same permission and org-isolation rules as the existing e2e MCP tools (a person sees only projects they can read in
  their own org). Never return secret values or passwords: reuse the library `Redactor` (library.rs) / the masking used
  for reports. Tool descriptions in plain English like the existing ones, and update the MCP docs/README where tools are
  listed (grep for get_issue_tests in docs/).
- Tests first, modelled on tests/explore_api.rs and the existing MCP tool tests (grep get_issue_tests in tests): list
  order/limit, a project in another org is invisible, an unknown run id is a clean error, secrets are redacted.
