# agents

An MCP (Model Context Protocol) server, so coding agents such as Claude Code can read and
change issues from inside a repository.

Crate `hub-mod-agents`, `pub struct AgentsModule;`, id `agents`, enabled by default.
Tables `agent_run`, `agent_run_event`, `agent_proposal`, `agent_run_changes`, `agent_runner`
(with their `_kept`/`_next` companions of a rebuild, `schema.rs`). Background work (`worker.rs`): the
server's own runs and the sweep for silent runners.

Callers authenticate like everywhere else (`AuthUser`): an agent sends an API token as
`Authorization: Bearer th_…`, and every tool then runs as that person, with their permissions.
Changes go through `hub_app::services`, so history, notifications and events look the same as
when the person does it in the web interface.

## Routes

All under `/api/m/agents`. Without valid credentials they answer 401.

### `GET /info`

```ts
AgentInfo = {
  endpoint: string,        // "<base_url>/api/m/agents/mcp"
  exampleCommand: string,  // claude mcp add --transport http team-hub <endpoint> --header "Authorization: Bearer <token>"
}
```

`<token>` is a placeholder for an API token (`POST /api/me/tokens`).

### `GET /tools`

Every tool an agent can call right now: the built-in ones, then those of each enabled module.

```ts
AgentToolInfo[] = [{
  name: string,
  description: string,
  readOnly: boolean,      // calling it changes nothing
  inputSchema: JsonValue, // JSON Schema of the arguments object
  module: string,         // "agents" for built-in tools, else the id of the module offering it
}]
```

### `POST /mcp`

The MCP endpoint: Streamable HTTP in its stateless form. The body is one JSON-RPC 2.0 message;
the answer is one `application/json` body. No SSE, no session id. `GET` and `DELETE` answer 405.

| Request | Answer |
|---|---|
| `initialize` | `{ protocolVersion, capabilities: { tools: { listChanged: false } }, serverInfo: { name: "team-hub", version }, instructions }`. `protocolVersion` echoes the client's when it is `2025-11-25`, `2025-06-18`, `2025-03-26` or `2024-11-05`, else `2025-11-25`. |
| `ping` | `{}` |
| `tools/list` | `{ tools: [{ name, description, inputSchema, annotations: { readOnlyHint } }] }` |
| `tools/call` with `{ name, arguments? }` | `{ content: [{ type: "text", text }], isError }` |
| a notification (no `id`), or a client's response | HTTP 202, empty body |

`text` is the tool's output as pretty-printed JSON (or as it is, when the tool returns a string).
A tool that fails (not found, forbidden, invalid input, unknown name of a status or person)
still answers `tools/call` successfully, with `isError: true` and the message as `text`.

JSON-RPC errors:

| Code | When | HTTP |
|---|---|---|
| `-32700` | the body is not JSON | 400 |
| `-32600` | not a JSON-RPC 2.0 request, a batch (array), or an `MCP-Protocol-Version` header this server does not speak | 400 |
| `-32601` | unknown method | 200 |
| `-32602` | `tools/call` without a name, with arguments that are not an object, or naming a tool that does not exist | 200 |
| `-32603` | the tool crashed | 200 |

## Built-in tools

Tools take and return names, not ids. A name nothing answers to is a tool error that lists the
valid ones, e.g. `Unknown status "Shipped" (valid: To Do, In Progress, In Review, Done)`.
`?` marks optional arguments.

| Tool | Arguments | Returns |
|---|---|---|
| `list_projects` | none | `[{ key, name, description, boardMode, role, openIssues, totalIssues, archived }]` |
| `get_project` | `key` | `{ key, name, description, boardMode, lead, strictWorkflow, statuses: [{ name, category }], issueTypes: [{ name, level }], priorities, openSprints: [{ name, state, startDate, endDate, goal }], versions: [{ name, released, releaseDate }], components, labels, people }` |
| `search_issues` | `query` (TQL or plain words), `limit?` (20, at most 100) | `{ total, issues: [row] }` |
| `get_issue` | `key` | `{ key, url, summary, type, status, statusCategory, priority, assignee, reporter, sprint, version, points, dueDate, labels, components, parent: { key, summary } \| null, estimate, timeSpent, createdAt, updatedAt, resolvedAt, description, subtasks: [{ key, summary, status, assignee }], links: [{ relation, key, summary, status }], comments: [{ author, createdAt, body }], panels }` |
| `create_issue` | `projectKey`, `summary`, `description?`, `type?`, `priority?`, `assignee?`, `labels?`, `parentKey?`, `points?` | row |
| `update_issue` | `key`, `summary?`, `description?`, `priority?`, `assignee?`, `labels?`, `points?`, `dueDate?`, `sprint?`, `version?` | row plus `changed: [field]` |
| `transition_issue` | `key`, `status` | row |
| `add_comment` | `key`, `body` | `{ key, commentId, createdAt, comments }` |
| `log_work` | `key`, `spent` (`"1h 30m"`), `note?` | `{ key, logged, totalSpent }` |
| `my_work` | none | `{ inProgress: [row], todo: [row] }` |

- row = `{ key, summary, status, type, priority, assignee, sprint, points }`.
- `priority` is `Highest`, `High`, `Medium`, `Low` or `Lowest` (a number from 1 to 5 is accepted too).
- `assignee` is a full name, an e-mail address or `"me"`.
- `sprint` is the name of a sprint that is not completed, or `"active"`.
- In `update_issue`, `assignee`, `points`, `dueDate`, `sprint` and `version` can be `null` to clear the field.
- `status` in `transition_issue` goes through `services::issues::status_by_name`: a status name,
  or a word such as `start`, `done`, `reopen`.
- `estimate`, `timeSpent`, `logged`, `totalSpent` are durations such as `"1h 30m"`.
- `relation` is `blocks`, `is blocked by`, `duplicates`, `is duplicated by` or `relates to`.
- `panels` is what other modules contribute to the issue page, keyed by module id.
- `my_work` lists up to 100 open issues assigned to the caller.

## Tools of other modules

`tools/list` and `GET /tools` append `Module::tools()` of every enabled module, and `tools/call`
falls through to `Module::call_tool(app, &user, name, arguments)`. When two tools share a name,
the built-in one wins, then the module loaded first. A module that is switched off takes its
tools with it.

Tool work runs on the Rayon pool (`app.run`).

## Agent runs

The server side of `docs/agent-runs.md`: people hand work on an issue to an agent, runners
carry it out, and what the agent wants to change comes back as proposals a person decides.
Tables `agent_run`, `agent_run_event`, `agent_proposal`, `agent_run_changes`, `agent_runner`. Every change to a
run announces `agent.run` (`{ runId, state, key }`, with project and issue) on the live stream.

Types are the contract's with an `Agent` prefix in `web/src/bindings/` (`AgentRun`,
`AgentRunDetail`, `AgentRunEvent`, `AgentProposal`, `AgentRunner`, `AgentRunKind`, …).

### For people

| Request | Answer |
|---|---|
| `POST /issues/{key}/runs` `{ kind, instructions?, model?, repo?, shared?, engine?, provider?, onRunner?, verification? }` | `AgentRun`; needs edit access; 400 for an engine and provider that do not work together, or an `onRunner` that does not announce them (docs/agent-runs.md → "Engines") |
| `POST /projects/{key}/runs` `{ kind: 'intake', instructions, model?, parentKey?, verification? }` | `AgentRun`; needs edit access; 409 when the server would not carry it out |
| `POST /projects/{key}/source-paths` `{ repo, branch, issueKey?, query? }` | `{ sha, paths }` with up to 12 matching paths. Requires edit access and linked GitHub access. |
| `GET /issues/{key}/runs` | `AgentRun[]`, newest first |
| `GET /runs?state=a,b&mine=true&project=KEY&limit=` | `AgentRun[]` in projects the caller sees |
| `GET /runs/{id}` | `AgentRunDetail` |
| `POST /runs/{id}/cancel` | `AgentRun`; needs edit access |
| `POST /runs/{id}/answer` `{ text }` | `AgentRunDetail`; needs edit access |
| `POST /proposals/{id}/decide` `{ approve, note?, payload? }` | `AgentRunDetail`; needs edit access |
| `GET /runners` | `AgentRunner[]`: the caller's own, and other people's that are online |
| `GET /settings` | `AgentSettings` (everyone; the keys' hints only for owners) |
| `PUT /settings` `{ provider?, providers?: [{ id, apiKey?, clearApiKey?, apiUrl?, defaultModel? }], apiKey?, clearApiKey?, apiUrl?, defaultModel?, serverKinds?, monthlyCapUsd? }` | `AgentSettings`; owners. The top-level `apiKey` … `defaultModel` are Anthropic's, as before there were providers. An OpenRouter `defaultModel` must be in its catalog: 400 when it is not, 502 when the catalog cannot be had |
| `GET /providers/{id}/models?refresh=` | `AgentModel[]` (everyone): Anthropic's, OpenAI's or Z.AI's list, or OpenRouter's catalog; 502 when OpenRouter cannot be reached and no catalog is kept, 404 for an unknown provider. `refresh=true` has OpenRouter's catalog fetched again (the picker's "refresh prices"), unless a fetch of that address began less than a minute ago: then the one kept is served |
| `POST /providers/{id}/models/refresh` | `AgentModelsRefresh` `{ models, outcome }` (TEAM-12): the models as `refresh=true` gives them, and how the refresh went (docs/agent-runs.md) |
| `GET /run-defaults?project=` | `AgentRunDefaults` `{ personal, project, resolved, source, pairs }` (TEAM-39): the caller's own default engine, provider and model for runs in code, the project's, and the one that wins |
| `PUT /run-defaults/personal` `{ engine, provider, model? }` or `null` | `AgentRunDefaults`; 400 for a pair that does not work together or a model the engine cannot use with the provider |
| `PUT /projects/{key}/run-default` `{ engine, provider, model? }` or `null` | `AgentRunDefaults`; project administrators; 400 as above |
| `GET /projects/{key}/trust` | `AgentTrust` `{ kinds: ProposalKind[] }` |
| `PUT /projects/{key}/trust` `{ kinds }` | `AgentTrust`; project administrators |

```ts
AgentSettings = {
  // the provider the server asks now:
  keyConfigured: boolean, keyHint: string | null, apiUrl: string,
  defaultModel: string, models: AgentModel[],
  provider: 'anthropic' | 'openai' | 'openrouter' | 'zai',    // Anthropic until an owner chooses another
  providers: { id, name, keyConfigured, keyHint, apiUrl, defaultModel, models }[],  // each of them
  serverKinds: RunKind[],              // what the server carries out itself
  monthlyCapUsd: number | null, spentThisMonthUsd: number,
  serverStatus: 'ready' | 'no_key' | 'cap_reached',
}
AgentModel = {
  id, name,
  inputPrice: number | null, outputPrice: number | null,  // USD per million tokens; null: not known yet
  contextLength: number | null,                           // OpenRouter's catalog or the provider's docs say it
  supportsTools: boolean,
  created: number | null,       // Unix seconds when OpenRouter added it; null for the providers' own lists
  pricesAsOf: string | null,    // '2026-12-08' for a provider's own list, the fetch (RFC 3339) for OpenRouter's catalog
}
```

### The model picker

The AI settings (each provider's default model), the run dialog and the intake form pick a model
with one picker (`web/model-picker.tsx`, TEAM-11), after
[openrouter-model-picker](https://github.com/jash90/openrouter-model-picker), for every provider:
search by id, name or vendor; a vendor filter (the prefix of an OpenRouter id, else the provider's
own vendor; a vendor with two prefixes, Meta's `meta/` and `meta-llama/`, is listed once, TEAM-95;
shown only with more than one vendor); orders by name, cheapest (three input tokens to
one output, unknown prices last), newest (only where models have a date: OpenRouter) and context
size (only where models have one); each model's prices per million tokens, input / output, and
context; "prices as of" the list's date, with "Refresh prices" where the list is fetched
(OpenRouter); and, in the run dialog and the intake form, the organization's default as the first
entry, which sends no model. The keyboard works from the search field: arrows, Page Up / Down,
Home, End, Enter (the row under the cursor; nothing with no row),
Escape; the row under the cursor has a ring in the accent colour. The search field, the filter,
the orders and the refresh stay above the list, which alone scrolls, to the model chosen when the
picker opens (TEAM-95). Its logic is in `web/models.ts`, tested without a page.

### For runners

`POST /runners/heartbeat`, `POST /runs/claim`, `POST /runs/{id}/events`,
`POST /runs/{id}/proposals`, `PATCH /runs/{id}`, `GET /runs/{id}`: bodies and answers as in the
contract. A runner is whoever's API token it sends; only the person whose runner claimed a run
may write to it (403 otherwise, 409 once the run has ended, except that its branch and its
pull request can still be recorded, and a push or a pull request settled). A runner that starts work itself sends its `runnerId`
with `POST /issues/{key}/runs` and gets the run already claimed; `POST /runs/claim` with a
`runId` takes that run or nothing.

### How it behaves (where the contract leaves room)

- **States.** A `question` puts the run in `waiting`; the answer puts it back in `running`.
  A proposal from a runner elsewhere puts the run in `waiting` too; the runner's next event, or
  the last decision, puts it back in `running`. The server's own run stays `running` until the
  model is through, then is `waiting` while proposals are undecided and `succeeded` after the
  last decision. `PATCH` accepts `running`, `waiting`, `succeeded`, `failed`, `cancelled`.
  Proposals can still be decided after a run has ended (not after it was cancelled).
- **Cancel.** A queued run, or a server run waiting for a person, is cancelled at once; any
  other gets `cancelRequested` and the runner stops. Cancelling rejects undecided proposals.
- **Claim** is one transaction (transactions are serialised), offers the oldest queued run of
  a wanted kind in a project the caller can see, requested by the caller or `shared`, and only
  one whose engine and provider the runner's last heartbeat announced.
- **Silence.** A `claimed` or `running` run whose runner has neither written to it nor sent a
  heartbeat for ten minutes returns to `queued` (a sweep every 30 s). A run that waits for a
  person is left alone. Runs the server was working on when it stopped are requeued at start.
- **Proposals** are checked on arrival against the issue's project (unknown status, person,
  type, priority → 400 with the valid names) and stored tidied. Each carries `preview`
  (not in the contract): `{ changes: [{ field, before, after }], descriptionDiff: [{ kind, text }] | null, allowed, issueType }`,
  computed against the issue as it is now while undecided, frozen at the decision.
  Approval applies through `hub_app::services` as the approver with `Actor::user_via(id, "AI agent")`,
  in one transaction: if anything fails nothing changes and the proposal is `failed` with the
  reason in `note`. `decide` may carry `payload`, the proposal as the person edited it.
  `result`: `{ changed, previousDescription? }`, `{ keys }`, `{ key }`, `{ commentId }`, `{ worklogId }`.
  New subtasks join their parent's sprint.
- **What leaves a computer.** A runner records a `push` or a `pull_request` proposal so that
  the run shows what waits in its app. `decide` refuses them (409), trust never covers them,
  the server's own runs cannot make them; the runner settles them with
  `POST /proposals/{id}/settle` once the person has pushed, opened the pull request, or declined.
- **Trust.** A proposal of a kind the project trusts is applied at once, as the run's requester.
  `create_issues` is never trusted (`AgentProposalKind::trustable`).
- **Notifications** (kind `agent`) go to the requester: a question, each proposal, finished, failed.

### The server as a runner

For `refine`, `breakdown`, `summarize`, `triage`, `custom` without a repository, and `intake`,
when a key is configured, the kind is switched on and this month's cap is not spent. Every kind
the server can run is on until an administrator chooses the kinds it takes; an installation
that saved its choice before `intake` existed has to turn it on. Worker threads of their own
(`worker.rs`, never the Rayon pool; `TEAM_HUB_SERVER_AGENT_RUNS` of them, 2 by default) take
such runs in turn across organizations (`Dispatcher`): of the organizations with a run the server
may take now and none in progress, the one served least recently goes next (never served:
the one with the oldest run), and of its runs the oldest. An organization never has two server
runs at once, so its key and cap are checked before each of its runs as before, and a long run
holds up only that organization's next one. Who was served is kept in memory and starts afresh
when the server restarts. Asked to stop, the server takes no new run and gives those in progress
9 of the 10 seconds it gives requests; one still going then is logged by id and requeued at the
next start. A run reads the issue through the same
data `get_issue` and `get_project` return (as the requester), and asks the model
of the provider the organization chose (`providers/`): Anthropic (`POST {apiUrl}/v1/messages`,
`anthropic-version: 2026-10-21`, tool use), OpenAI (its Responses API, `POST {apiUrl}/responses`
with `apiUrl` such as `https://api.openai.com/v1`, Bearer key, function tools, `store: false`; on
Chat Completions OpenAI refuses function tools for its models, TEAM-114), OpenRouter (Chat
Completions, `POST {apiUrl}/chat/completions` with `https://openrouter.ai/api/v1`, a `system`
message and `max_tokens`) or Z.AI (the same with `https://api.z.ai/api/paas/v4`,
`reasoning_effort`). Each provider
has its own key (org secrets `agents.api_key`, `agents.api_key.openai`,
`agents.api_key.openrouter`, `agents.api_key.zai`), address and default model; a key goes only to its own provider's
address, and only for its own organization's runs. A run that names a model of another provider
than the chosen one gets the chosen provider's default. The run records `model` and `provider`.
The model's text
becomes `message` events, its tool calls proposals; a refused proposal goes back to the model
as an error to correct. Limits, per kind (`model::max_steps`, `max_output_tokens`, `timeout`):
6 steps, 8,000 output tokens per answer and 180 seconds for it to come (`intake`: 8 steps,
16,000 tokens, 480 seconds), and 400,000 tokens per run. 429, 529 and 5xx are retried four times with growing pauses (or `retry-after`); an answer
that did not come in time is not asked for again, and the run fails; an OpenAI 429 that says
the account has no credit left is not retried. Answers are asked for whole, not streamed. Cost
is computed from the reported usage and the price lists in `providers/mod.rs`. On OpenAI the
cap of an answer (`max_output_tokens`) is doubled for models that reason, since reasoning counts
against it, and their reasoning comes back encrypted and goes with the next request unchanged, as
nothing is stored at OpenAI (`providers/responses.rs`); GPT-6 Luna is asked with
`reasoning.effort: none`, and answers without reasoning.

OpenRouter lists no models in the code: its catalog (`providers/openrouter.rs`) is fetched from
`GET {apiUrl}/models?supported_parameters=tools`, which needs no key, and kept in memory for six
hours per instance and address; when it cannot be fetched again the one kept is served, however
old. Only models that call tools and have prices are kept: prices per token become prices per
million tokens, and a model without a price, with one that is not a number, or with a negative
one (`-1`: routers such as `openrouter/auto`) is left out, so the monthly cap never meets a model
it cannot price. `GET /settings` never waits for OpenRouter: it lists the catalog kept, or the
default alone. The default, until an owner chooses another, is `anthropic/claude-sonnet-5.5`. A
run that names an OpenRouter model (`vendor/model`) the catalog does not have fails with "The
model … is not available on OpenRouter", rather than going to another model; without any catalog
the run goes ahead with the id it has. An OpenRouter answer says what it cost (`usage.cost`, plus
`cost_details.upstream_inference_cost` when the key is the organization's own at the upstream
provider, `is_byok`), and the run is charged that; the catalog's prices are the fallback.
Requests carry `X-Title: TeamHub`, and `HTTP-Referer` with the instance's address when
`TEAM_HUB_BASE_URL` is an https one. A runner that takes a run keeps the provider the run asked
for and the run's model when it can be that provider's (an OpenRouter id is `vendor/model`, a GLM
id is Z.AI's). A model of another provider is dropped, and the runner picks its own.

Z.AI (`providers::ZAI_MODELS`) offers GLM-5.4 (the default), GLM-5.3 and GLM-5.3-Flash, the
models its GLM Coding Plan may call too; Z.AI documents no list of models to fetch, so they are
listed in the code with their prices (input, cached input, output; a write to its cache is priced
as input, as Z.AI reports only reads). They always reason: requests ask `reasoning_effort: high`
(they take only `low`, `high` and `max`) and double `max_tokens` as on OpenAI, and the model's
`reasoning_content` goes back, unchanged, with its answer on the next step ("Preserved Thinking",
on by default from GLM-5.4), never shown on the run. A 429 with Z.AI's code 1113 (no balance) or
1308–1321 (a limit of its plan reached, an expired plan, a model the plan lacks) is not retried;
its rate limit (1302) and overload (1305) are. `finish_reason: sensitive` is a refusal. The
address stays editable: an organization on the GLM Coding Plan sets
`https://api.z.ai/api/coding/paas/v4`. A runner that takes a run keeps the provider the run
asked for and the run's model when it can be that provider's (an OpenRouter id is `vendor/model`,
a GLM id is Z.AI's). A model of another provider is dropped, and the runner picks its own.

A further provider that speaks Chat Completions is one more entry in `providers::PROVIDERS` with
its own `ChatDialect`, key secret, settings and models.

Some kinds may read the tracker before they propose (`model::read_tools`): `triage` has
`find_similar_issues` (the run's project, `search::similar`) and `search_issues` (the built-in
tool), both carried out as the requester; `intake` has those and `get_issue` (cut to what
judging a duplicate needs), and `report_duplicates` to say that existing issues already cover
the request. Each search is a `tool` event on the run. The tools stay the same on every step
(the model's earlier thinking is checked against them, and most models refuse a forced call),
so a run's last step is told instead that reading answers no more and that it should end with
what it found. An `intake` run that has neither proposed nor reported when its steps run out
fails. A run either reports existing issues or proposes new ones: whichever comes first stands,
and the other is refused. The issues an `intake` run names (`related`, `possibleDuplicates`,
`report_duplicates`) are its own project's: whoever sees the run sees them.

One proposal is decided by one person at a time: a second decision while the first is under
way is refused (409). Approving may create issues in another system (Jira) before anything is
stored here, and a second approval would create them there again.

An `intake` run is given the project, the 15 issues most like the description
(`search::similar`, as the requester) and, when the requester chose an epic, that epic with
the issues under it.

### Checking source before drafting

**Check repository files before drafting** is optional on intake, refinement and the
acceptance criteria preset. Without it these operations read tracker data only.
Choose a GitHub repository connected to the project and a branch. **Find matching
files** ranks available paths locally by the request, issue title and optional keywords.
It sends no file contents to the model. Select the relevant files, or enter paths
manually. Review them before consenting to share source with the configured AI provider.

The request includes `verification` with `repo`, `branch`, `paths`, `shareWithModel: true`
and optionally `expectedSha` from the path search. Select one to six regular source
files, at most 64 KiB total. The server verifies project permissions and GitHub access,
reads at one commit, and stops if a supplied SHA changed or any file is unavailable.
The run records file paths and commit, and the proposal must acknowledge that commit.
The check covers only those files. People who can view the run can read the conclusions.
Every proposal from such a run requires a person's approval, even in a project that
normally applies field changes automatically. A runner cannot claim this work.

### Measuring intake quality

How well a real model does is measured by `tests/intake_eval.rs` (ignored by default; it needs
`INTAKE_EVAL_API_KEY` and costs about a dollar): 10 descriptions of work the tracker already has
and 10 of new work, 4 of them big enough for an epic, against the 40 issues of
`crates/hub-app/tests/similar.rs`. The thresholds were set before the first run: at least 9 of
10 repeated issues found, at most 1 false alarm on the new work, and the right shape (an epic or
not) for at least 8 of 10. On 3 December 2026, with `claude-sonnet-5-5`: 10/10 found, 0 false
alarms, 10/10 shaped right, $0.72 for the 20 runs (3–8 cents each), 43 seconds with 4 workers.

The model can do nothing except through proposals and events. Tracker text, including what the
read tools answer, reaches it inside delimited blocks it is told not to take instructions from;
a block cannot be closed from inside (`<` is escaped).

### MCP tools for runners

`list_my_runs`, `get_run { runId }`, `report_progress { runId, text }`,
`ask_question { runId, text }`, `propose { runId, kind, payload }`,
`finish_run { runId, summary, state?, branch?, pullRequestUrl? }`. The first write to a queued
run the caller may take claims it (runner id `mcp-<userId>`). An MCP client announces no engine
and takes only runs for Claude Code that asked for no provider (Anthropic); `list_my_runs` lists the
others with `takeable: false`, and writing to one answers with the reason. The run page names no engine for
such a run: an MCP client may be any agent (TEAM-104).

### What other screens get

- `issue.ext.agents = { working, waiting }` on rows with a run in progress or waiting for a person.
- `issue.panels.agents = { runs: AgentRun[] }`.
- `dashboard.ext.agents = { waiting: AgentRun[] }`: the viewer's runs that need them.

## Web

`web/index.tsx`: the issue panel "AI agent" (`panel.tsx`), the page `/agents` (`page.tsx`), the
run and proposal views shared by both (`runs.tsx`), the settings tab and the project settings
tab "AI agent" (`settings.tsx`), badges and the "My work" section.

A description becomes issues through one form, `IntakeForm` (`intake.tsx`), offered in two
places: the tab "Describe it for the agent" in the "Create issue" dialog (the `createModes`
slot), and "New from description" on `/agents`. Once started, the form shows the run. A
`create_issues` proposal is changed before approving in a tree editor (the epic on or off, the
issues' text, type, priority and order, issues left out or added, links dropped). A run that
named existing issues shows them, with "Create anyway"; one that proposed nothing offers
"Complete and run again". Both put its text back into the form. `/agents` lists a project's
runs (`withoutIssue=true`) with the issues' runs.

## Code

- `runs.rs`: runs, events, runners, claim, the sweep for silent runners.
- `proposals.rs`: checking, previewing, deciding and applying proposals; project trust.
- `worker.rs`, `model.rs`, `settings.rs`: the server as a runner, the model client and prompts, its settings.
- `routes.rs`, `runner_tools.rs`: the HTTP routes and the MCP tools over the same functions.
- `tests/runs.rs`: all of the above against a model endpoint faked on `127.0.0.1`.
- `lib.rs`: the module, its hooks, the MCP endpoint and its methods.
- `rpc.rs`: telling requests, notifications and invalid messages apart.
- `catalog.rs`: built-in tools plus the modules' tools.
- `builtin.rs`: the built-in tools.
- `names.rs`: names ↔ ids.
- `run_defaults.rs`: a person's and a project's default engine, provider and model for runs in code.
- `providers/`: the model providers the server's runs call.
- `scheduled.rs`: scheduled runs.
- `schema.rs`: the module's tables.
- `tests/mcp.rs`: everything through the module's router.
