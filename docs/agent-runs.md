# Agent runs: the contract

An **agent run** is a piece of work on an issue handed to an AI agent. The web interface
starts runs and shows them; **runners** carry them out: the server itself for work that
needs no repository, the desktop app (or any other client with an API token) for work in
code. This file is the contract between the three; the `agents` module implements the server
side under `/api/m/agents`.

The `agents` module implements this; where it had to decide something this file leaves
open (state changes around proposals, who counts as a runner, what cancel does), its
[README](../modules/agents/README.md) is the reference.

The rule that holds everywhere: **an agent proposes, a person decides.** A run can read
whatever its requester can read, but changes to issues are *proposals* that take effect when
a person approves them (or at once, for the kinds a project has chosen to trust).

## Types

```ts
type RunKind =
  | 'refine'      // improve the description, add acceptance criteria   → update_fields proposal
  | 'breakdown'   // split into subtasks                                  → create_subtasks proposal
  | 'summarize'   // summarise description, comments and code state       → a message, no proposal
  | 'triage'      // suggest priority, labels, duplicates                 → update_fields + comment proposals
  | 'implement'   // make the change in a repository: branch, commits, pull request
  | 'review'      // review the issue's pull request
  | 'custom'      // free instructions
  | 'intake';     // turn a description into issues of a project → one create_issues proposal, or
                  // a report of issues that already cover it; a run with no issue, the server's only

type RunState = 'queued' | 'claimed' | 'running' | 'waiting' | 'succeeded' | 'failed' | 'cancelled';
// waiting = the run needs a person: a question to answer or a proposal to decide.

type Engine = 'claude-code' | 'codex' | 'codex-login';     // what a runner carries a run out with
type Provider = 'anthropic' | 'openai' | 'openrouter' | 'zai'; // whose models it uses

type AgentRun = {
  id: number;
  issueKey: string | null;     // null: a project's run (intake) until it is given the issue it made
  issueSummary: string;        // a project's run: the first line of what it was asked
  projectKey: string;
  parentKey: string | null;    // the epic a person chose for what a project's run proposes
  kind: RunKind;
  instructions: string;        // extra guidance from the requester; may be empty
  state: RunState;
  requestedBy: number;         // user id
  shared: boolean;             // false: only the requester's runners may claim it
  runnerId: string | null;     // who carries it out: "server", or a runner's id
  runnerName: string | null;   // "Server", "Desktop · Bartek's MacBook"
  model: string | null;
  engine: Engine;              // 'claude-code' for a run that asked for none
  provider: Provider | null;   // the server's run: whom the server asked; else the provider the run
                               // asked its engine to use; null: none asked (Claude Code: Anthropic)
  engineUnserved: boolean;     // queued for an engine and provider that no connected runner it
                               // would be given to announces
  repo: string | null;         // "owner/name", for work in code
  branch: string | null;
  pullRequestUrl: string | null;
  summary: string | null;      // the result in a few sentences (Markdown)
  inputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
  cancelRequested: boolean;
  pendingProposals: number;
  pendingQuestion: boolean;
  createdAt: string;
  startedAt: string | null;
  finishedAt: string | null;
};

type RunEvent = {
  id: number;
  runId: number;
  kind: 'message' | 'tool' | 'status' | 'question' | 'answer' | 'error';
  text: string;                // Markdown for message/question/answer; one line for tool/status
  data: unknown;               // optional details (a command, a file list)
  actorId: number | null;      // the person, for answers
  at: string;
};

type ProposalKind = 'comment' | 'transition' | 'update_fields' | 'create_subtasks' | 'create_issue' | 'log_work'
  | 'create_issues'            // only from a run with no issue (intake); never trusted
  | 'push' | 'pull_request';   // decided in the runner's app, see below

type AgentProposal = {
  id: number;
  runId: number;
  kind: ProposalKind;
  payload: unknown;            // see below
  state: 'pending' | 'approved' | 'rejected' | 'failed';
  decidedBy: number | null;
  decidedAt: string | null;
  note: string | null;         // the person's reason, or why applying it failed
  result: unknown;             // what applying it produced, e.g. { keys: ["WEB-31", "WEB-32"] }
};

// `events` is empty once the run ended more than 90 days ago (TEAM-63, `services::retention`):
// the run, its summary and its proposals stay.
type AgentRunDetail = { run: AgentRun; events: RunEvent[]; proposals: AgentProposal[] };

type AgentRunner = {
  id: string;                  // stable per installation
  name: string;
  userId: number;
  kinds: RunKind[];
  projects: string[] | null;   // project keys it has repositories for; null = any
  version: string;
  lastSeenAt: string;
  online: boolean;             // seen in the last two minutes
  engines: { engine: Engine; providers: Provider[] }[]; // what it announced; see "Engines"
};
```

Proposal payloads:

| Kind | Payload |
|---|---|
| `comment` | `{ body }` |
| `transition` | `{ status }` (a status name of the issue's project) |
| `update_fields` | any of `{ summary, description, priority, labels, points, assignee, dueDate }` (names, not ids) |
| `create_subtasks` | `{ items: [{ summary, description? }] }` |
| `create_issue` | `{ projectKey, summary, description?, type?, parentKey? }` |
| `create_issues` | `{ epic?: Item, parentKey?, issues: (Item & { points? })[], related?: string[], possibleDuplicates?: { key, why }[] }` with `Item = { summary, description?, type?, priority?, labels? }`: 1 to 20 issues (none only with `epic`), `epic` or `parentKey` (an epic of the run's project), not both; in the run's project, and so are the keys it names; result `{ keys, epicKey? }` |
| `log_work` | `{ spent, note? }` (`spent` as "1h 30m") |
| `push` | `{ branch, note? }`; result `{ commit }` |
| `pull_request` | `{ title, body?, head?, base? }`; result `{ url }` |

`push` and `pull_request` are different in kind: they happen on the computer that has the
code, after a person has looked at the changes there. A runner (never the server's own run)
records them so that the run shows what is waiting; nobody decides them here (`decide`
answers 409), no project can trust them in advance, and the runner says how it went with
`POST /proposals/{id}/settle`.

An approved proposal is applied through the ordinary services, as the approving person, with
the label "AI agent" in the history.

`create_issues` makes the epic first, then the issues under it (or under `parentKey`), with no
sprint and nobody assigned, links the epic (or the first issue) to `related` as "relates to",
and gives the run the issue it made: the new epic, the chosen one, or the first issue. A person
may send an edited payload with the approval; it is checked again. No project can trust this
kind. When an `intake` run finds that existing issues already cover the request, it proposes
nothing and records a `tool` event "Found existing issues" with
`data: { duplicates: [{ key, summary, status, why }] }`.

## For people (the web interface)

| Request | Answer |
|---|---|
| `POST /issues/{key}/runs` `{ kind, instructions?, model?, repo?, shared?, engine?, provider?, onRunner? }` | `AgentRun` (needs edit access to the project); 400 for `intake`, for an engine and provider that do not work together (see "Engines"), and for an `onRunner` that does not announce them |
| `POST /projects/{key}/runs` `{ kind: 'intake', instructions, model?, parentKey? }` | `AgentRun` (needs edit access to the project); 400 for a kind that works on an issue, empty instructions, a `parentKey` that is not an epic of the project, or an engine or provider (the server runs none); 409 when the provider of `intake` (its own, else the default: see "A provider and model per activity") has no key, the server has spent its cap, or does not take `intake` (an administrator turned it off) |
| `GET /issues/{key}/runs` | `AgentRun[]`, newest first |
| `GET /runs?state=&mine=true&project=&withoutIssue=true&limit=` | `AgentRun[]` the caller may see: runs on issues, or with `withoutIssue=true` only a project's runs |
| `GET /runs/{id}` | `AgentRunDetail` |
| `POST /runs/{id}/cancel` | `AgentRun` (sets `cancelRequested`; a queued run is cancelled at once) |
| `POST /runs/{id}/answer` `{ text }` | `AgentRunDetail` (adds an `answer` event; `waiting` → `running`) |
| `POST /proposals/{id}/decide` `{ approve, note? }` | `AgentRunDetail` (applies the proposal when approved) |
| `GET /runners` | `AgentRunner[]` the caller may see (their own, and shared ones) |
| `GET /run-defaults?project=` | `AgentRunDefaults` `{ personal, project, resolved, source, pairs }` (TEAM-39, see "Defaults for runs in code"): the caller's own default in their organization, the project's (with `project`, a key the caller may see; 404 otherwise), the one that wins and where from (`personal`, `project` or `organization`), and every engine and provider that work together with the model a run for them gets when none is picked |
| `PUT /run-defaults/personal` `{ engine, provider, model? }` or `null` | `AgentRunDefaults`: the caller's own default in their organization, or none; 400 for a pair that does not work together or a model the engine cannot use with the provider |
| `PUT /projects/{key}/run-default` `{ engine, provider, model? }` or `null` (administrators of the project) | `AgentRunDefaults` with the project's default, or none; 400 as above |
| `GET /settings`, `PUT /settings` (owners of the organization) | the model provider the server asks (Anthropic, OpenAI, OpenRouter or Z.AI), and for each provider its key (hint only), address and default model; which run kinds the server carries out. An OpenRouter default model is checked against its catalog (400 when it is not there, 502 when the catalog cannot be had); while another caller fetches the catalog for the first time, the save waits for that fetch. A fetch that times out (20 seconds) gives the save 502, OpenRouter could not be reached; a save still waiting once that fetch's 20 seconds are up fetches the catalog again itself, so a save can take about 40 seconds in all. 503 only when yet another caller has taken that second fetch over |
| `GET /providers/{id}/models?refresh=` | `AgentModel[]` `{ id, name, inputPrice, outputPrice, contextLength, supportsTools, created, pricesAsOf }` (USD per million tokens; `created` in Unix seconds where OpenRouter says; `pricesAsOf` the day a provider's own prices were written down, or the moment OpenRouter's catalog was fetched) for anyone in the organization: Anthropic's, OpenAI's or Z.AI's list, or OpenRouter's catalog of models that call tools, fetched from OpenRouter and kept for six hours; 502 when OpenRouter cannot be reached and none is kept, 503 ("being fetched; try again shortly") while the first fetch is under way; `refresh=true` has the catalog fetched again (the model picker's "refresh prices", TEAM-11), unless a fetch of that address began less than a minute ago |
| `POST /providers/{id}/models/refresh` | `AgentModelsRefresh` `{ models, outcome }` for anyone in the organization (TEAM-12): the models as `refresh=true` gives them, and how the refresh went, so the picker can say why the prices did not change: `fetched` (asked now), `throttled` (a fetch of that address began less than a minute ago, so OpenRouter was not asked), `busy` (another reader is fetching it right now; the catalog kept is served), `unreachable` (OpenRouter was asked and could not be had, now or by a fetch that began less than a minute ago, which is not repeated before the minute is out (TEAM-95); the catalog kept is served with 200), or `listed` for a provider without a catalog. 502 and 503 as above when nothing is kept |

### A provider and model per activity (TEAM-12)

`PUT /settings` takes `activityModels: [{ activity, provider, model? }]`: each entry gives one activity a provider
and one of its models (no `model`: that provider's default model), or with `provider: null` gives it back to the
organization's default. Activities left out keep theirs. The activities are the kinds the server carries out
(`refine`, `breakdown`, `summarize`, `triage`, `custom`, `intake`) and `explore`, which covers every e2e job whose
runner is handed the organization's model (an exploration, the tests made from one, a scenario's run), so the model
a job is checked against when it is asked for is the one its runner is handed.

- A provider the organization has no key for is refused (400), after the same save's keys are applied, so a key and
  the activity that uses it can be saved together. A model must be one of the provider's (400); an OpenRouter model
  is checked against its catalog, fetched before the save as for a default model.
- `GET /settings` lists every activity in `activityModels` (`AgentActivityModel`): what was assigned (`provider`,
  `model`), whom it asks now (`effectiveProvider`, `effectiveModel`), `fallsBack` when the provider assigned has no
  key any more, and `ready` (that provider has a key and the month's cap is not spent).
- A run is carried out with, in this order: the model the run names, when it is one of the activity's provider's;
  else the activity's model; else the organization's default (the provider chosen and its default model). When the
  key of the provider assigned is removed later, the assignment stays, the default stands in, the settings say
  `fallsBack`, and each run says "{provider} has no key any more, so the organization's default model is used".
- The server takes a run of a kind while that kind's provider has a key, whether or not the default has one;
  `serverStatus` and `keyConfigured` still describe the default. A run's `provider` and `costUsd` are those of the
  provider actually asked, and the monthly cap counts what every provider cost together.
- Other modules ask for an activity's model through `App::org_model_for(connection, org, activity)` (e2e asks for
  `explore`); `App::org_model` stays the organization's default.

### Limits of the instance's administrator

The instance's operator limits each organization's AI from outside it (`PUT /api/admin/orgs/{id}/ai`
`{ aiOff, allowedProviders, allowedModels, monthlyCeilingUsd }`, `services::limits`), and `GET /settings` shows the
owners what holds in `limits`, with `effectiveCapUsd`:

- `aiOff` wins over everything: the server takes none of the organization's runs (they wait in the queue), no run
  can be started for the server or any runner (409, "The administrator of this instance has turned AI off for this
  organization"), a runner claiming a run queued before is refused with that reason, no exploration starts and no key
  goes to any runner (`App::org_model_for` answers the refusal). `serverStatus` is `ai_off`.
- `allowedProviders` (absent: every one) and `allowedModels` by provider (a provider left out: every model). An owner's
  save that chooses a provider or model outside them is refused (400), saying which; settings that already point
  outside them stay, and each activity they hold back says why in `refusal` (`ready` false), runs of it are refused
  with that reason, an exploration's model is not handed, and `serverStatus` is `not_allowed` when the default is held
  back. A run naming a model outside the list fails with the reason at its turn.
- `monthlyCeilingUsd`: the cap that holds is the owners' cap held under the ceiling, or the ceiling when they set
  none. An owner cannot save a cap above it, nor remove the cap while there is one (400).

The operator reads the organization's AI through `GET /api/admin/orgs/{id}/limits` (`OrgLimits.aiView`,
`Module::org_ai_view`): which providers have a key (yes or no), the default and each activity's provider and model,
the kinds the server carries out, the owners' cap, the cap that holds, what was spent this month and the status;
never a key, its hint or the address it goes to. The instance-wide limits on a run (`GET`/`PUT /api/admin/limits`:
`maxRunTokens`, `maxOutputTokens`, `maxSteps`, defaults 400,000, 8,000 and 6) are read as each run starts; an
`intake` run keeps its own 16,000 tokens an answer and 8 steps. How many runs the server carries out at once
(`serverAgentRuns`, the environment's `TEAM_HUB_SERVER_AGENT_RUNS` until set) is read each time a run is taken.

## For runners

A runner authenticates with an API token and acts as that person, or, when it is shared, with a
credential of its own and acts as nobody (docs/runners.md → "A shared runner's own credential").

| Request | Answer |
|---|---|
| `POST /runners/heartbeat` `{ runnerId, name, kinds, projects?, version, engines? }` | `{ ok: true }`; call every 30–60 s. `engines`: see "Engines" |
| `POST /runs/claim` `{ runnerId, kinds, projects?, runId? }` | `AgentRunDetail` of the oldest matching queued run, now `claimed` by this runner; `null` when there is none. With `runId`, that run or nothing. A run is offered to the requester's own runners, or to anyone's when it is `shared`, and only when the runner's last heartbeat announced the run's engine with its provider. A run whose requester left the organization, is switched off there, or is suspended by the instance's administrator is offered to nobody meanwhile, nor is one asked for in a session of the organization's identity provider once that provider is gone. A project's run (no issue) is never offered. |
| `POST /issues/{key}/runs` `{ …, runnerId }` | `AgentRun` created already `claimed` by the caller's own runner (which must have sent a heartbeat announcing the run's engine and provider; 400 otherwise), for a runner that starts its own work: no other runner can take it in between. |
| `POST /runs/{id}/events` `{ kind, text, data? }` | `{ id }` — a `question` puts the run in `waiting`. An `answer` is what the person said to the agent in the runner's own app, recorded as said by them; it answers no pending question (409 then: use `POST /runs/{id}/answer`). |
| `POST /runs/{id}/proposals` `{ kind, payload }` | `AgentProposal` |
| `PATCH /runs/{id}` `{ state?, summary?, branch?, pullRequestUrl?, model?, inputTokens?, outputTokens?, costUsd? }` | `AgentRun` — read `cancelRequested` from the answer and stop when it is set |
| `POST /proposals/{id}/settle` `{ approve, note?, result? }` | `AgentRunDetail` — for a `push` or `pull_request` of a run this runner holds: done (with `{ commit }` or `{ url }`) or declined, recorded as the person's decision. Allowed after the run has ended. |
| `GET /runs/{id}` | `AgentRunDetail` — where answers and decisions show up |

The claimed run's `engine` and `provider` say what to start: the runner starts the engine's
helper (`StartThread.engine`, docs/sidecar-protocol.md) and keeps both for every turn.

Only the runner that claimed a run may write to it. A claimed run whose runner has not been
heard from for ten minutes goes back to `queued`. Once a run has ended, writes answer 409,
with one exception: its runner may still `PATCH` `branch` and `pullRequestUrl`, because the
push and the pull request usually happen after a person has looked at the result.

From TEAM-125 on, a run's id is never given again, not even after its issue and its runs are
deleted (`AUTOINCREMENT`). Ids of runs deleted before that version are not known and may come
back once. Runners keep a thread for each run they took and know it by the
run's id. If an id came back, a runner that still had a thread for the old run would take the
new run and never start it.

## Engines

A run asks for an `engine`, the program a runner carries it out with, and a `provider`, whose
models that engine uses (TEAM-33). Both are optional: a run that asks for neither is Claude Code
with Anthropic, which is what every run was before engines, and a run that names only the engine
gets the engine's own provider (Codex: OpenAI). The pairs that work are those
docs/engines-and-providers.md supports: Claude Code with Anthropic, Z.AI or OpenRouter, and Codex
with OpenAI; any other is refused with 400 when the run is started, because no runner could take
it. Retry starts a run again with the engine and provider it asked for.

A runner announces on its heartbeat what it runs: `engines` is a list whose entries are an
engine's id (`"codex"`: with the engine's own provider) or `{ id, providers }`. Entries this
server does not know are dropped, not refused. A runner whose heartbeat has no `engines`, a runner
from before engines, runs Claude Code with Anthropic; every heartbeat replaces what the last one
said. `AgentRunner.engines` shows what was announced. A shared runner works with the requester's
own model key for the run's provider (TEAM-34): it takes every pair it announces, but a run only
when its requester stored that provider's key (docs/runners.md → "Shared runners"), and is handed
that one key (`credentials.modelKey`). A shared runner announces Claude Code with Anthropic, Z.AI
and OpenRouter (TEAM-36), and points the helper at the run's provider with that key; when it has the
Codex helper it announces Codex with OpenAI too, and gives that helper the OpenAI key as
`CODEX_API_KEY` (TEAM-37). No other provider's key reaches Codex, and no OpenAI key reaches Claude
Code. The desktop app and a runner of somebody's own are handed no key, and announce their engines
by id alone (a runner of somebody's own announces Claude Code alone: its own key is an Anthropic one).

`codex-login` (TEAM-100) is Codex with OpenAI run on the person's own Codex (ChatGPT) sign-in, as
the desktop app does it once they signed in there; `codex` is Codex with an OpenAI key. A run asks
for one or the other. The server counts `codex-login` only in the heartbeat of a person's desktop
app (`interactive`, not `shared`), and offers a `codex-login` run only to its requester's own
desktop app (in `claim`, sent by name, started with `runnerId`, and in `engineUnserved`), whatever
the run's `shared` says: anyone else's computer would run it on their own sign-in. Such a run needs
no stored key.

Every way a queued run is taken checks the pair:

- `POST /runs/claim` offers a runner only runs whose engine and provider its last heartbeat
  announced;
- a run sent to a runner by name (`onRunner`), and one started already claimed by the caller's own
  runner (`runnerId`), are refused with 400 when that runner does not announce them, and, when
  it is a shared runner, with 409 when the requester has no key for the run's provider;
- the server runs no engine: it carries out only runs that asked for none;
- an MCP client announces no engine either: it takes only runs that asked for none.
  `list_my_runs` lists the others with `takeable: false`, and taking one answers with the reason.

A queued run for an engine and provider that no runner connected now announces (seen in the last
two minutes) among those a claim would hand it to (not one that takes only runs sent to it by name,
somebody else's for a run not shared, one of other kinds or projects; for a run sent by name, that
runner, also for Claude Code with Anthropic) has `engineUnserved: true`, and the web says
"No runner supports the Codex engine with OpenAI right now", or for a run sent by name to a
connected runner, that this runner does not announce the engine. It stays queued and is taken as
soon as such a runner claims.

### Defaults for runs in code (TEAM-39)

The web orders a run in code (`implement`, `review`) with an engine, a provider and a model picked
in the dialog. The picker offers every pair that works together, and lets one be picked when a
runner would be offered the run and announces the pair: the runner it is sent to by name, or in the
queue a connected runner that works on the project and the kind and takes the requester's runs
(their own, the team's, or anyone's when the run is shared). On the team's runner the requester also
needs their key for the provider (Settings → My keys). Claude Code with Anthropic can always be
picked for the queue, where such a run waits for a runner as before. A pair that cannot be picked is
shown with why. The model list holds what the engine can use with the provider (on Z.AI no Claude
model, on OpenRouter only `anthropic/…` ones, as the desktop runner checks). Left at its default
entry, shown as the runner's default with the model it likely gets (`AgentRunPair.defaultModel`:
the organization's default of the provider when the engine can use it, else the provider's own),
the run names no model, and the runner chooses it as before: the provider's default, for Anthropic
the runner's own setting, for Codex on a ChatGPT sign-in (`codex-login`) the engine's own. A Codex
run with an OpenAI key (`codex`) that names no model is given that default model by the server when
a runner takes it (TEAM-111), so that the run shows the model it ran on; Codex would otherwise pick
its own and tell nobody. A model picked, or named by the default the picker started from, is named
on the run.

**Cost of a Codex run (TEAM-111).** Codex reports tokens and no price, so when the runner of a
`codex` run reports tokens without a cost, the server prices the run's token totals with OpenAI's
price list (`modules/agents/src/providers/mod.rs`, `OPENAI_MODELS`). A cost the runner sent stays,
and a model without prices leaves the cost empty. The cost is an estimate: all input is priced at
the full rate, because the runner does not pass on how many input tokens were read from OpenAI's
cache (so it is usually above the bill), and at the base prices, because only the session's totals
are known (a request above 272K input tokens costs more). Like every runner's run, it does not count
toward the monthly cap, which sums only the runs the server carries out. `codex-login` runs are paid
by the person's ChatGPT plan and are not priced.

The picker starts with the person's own default, else the project's, else Claude Code with
Anthropic and the organization's default model, passing over a default that cannot be picked now
and saying so. A person sets theirs in Settings → AI agents, an administrator of a project the
project's in its settings (AI agent); each is a settings row of the organization
(`agent_run_default:user:<id>`, `agent_run_default:project:<id>`), gone with the membership and
with the project. A default only fills the picker. The server applies none: a run that names no
engine and no provider is Claude Code with Anthropic, also when the desktop app, a scheduled task or
Retry orders it. `POST /issues/{key}/runs` checks the pair it is given as above; a queued run whose
pair no connected runner serves still waits (`engineUnserved`), and one whose requester has no key
waits for the key.

The Runners page shows each runner's engines with their providers (`RunnerWork.engines`, as
`engine/provider` pairs), and the desktop app shows the engine and provider of a thread's run.
The run page names the engine and provider of a run a runner took or waits for (it asked for an
engine, or works in a repository); not of the server's run, nor of one an MCP client holds (runner
id `mcp-<userId>`): that client may be any agent, so the page cannot say which engine ran it
(TEAM-104).

`provider` on a run the server carried out is still whom the server asked; while the server holds
a run, and after, that is what it shows. A runner that takes a run keeps the provider the run asked
for, and the run's model when it can be that provider's (an OpenRouter id is `vendor/model`, one
another provider lists is that provider's); a model of another provider is dropped and the runner
picks its own.

## Live

Every change to a run announces `agent.run` on the live stream (`GET /api/stream`) with
`{ runId, state }`, the issue and the project, so open pages and runners need not poll.

## What a runner is given

`GET /runs/{id}` is enough to start: the issue key, the kind and the instructions. The issue
itself (description, comments, links, code state, linked pages) is read through the ordinary
API or through the MCP tools (`get_issue`, `get_issue_development`, `search_pages`, …), which
a coding agent can use directly.

## Headless runners

A runner that has nobody at it (a container, a server) says so on every heartbeat:
`{ runnerId, name, kinds, projects?, version, engines?, interactive: false }` (`interactive`
defaults to true: the desktop app). `AgentRunner.interactive` reports it.

For a run held by a headless runner, the web is where things are decided:

- **Changes.** The runner uploads what the thread has committed, so a person can look
  before anything is pushed: `PUT /runs/{id}/changes`
  `{ base, head, commits: [{ sha, subject, author? }], files: [{ path, status, additions, deletions }], patch, truncated }`
  (`patch` is a unified diff of at most 2 MB; `truncated` says it was cut; `status` is
  `added | modified | deleted | renamed`). `GET /runs/{id}/changes` returns it (404 when there
  is none) to anyone who can see the run; `AgentRun.hasChanges` says whether there is one.
- **`push` and `pull_request` proposals** are decided with the ordinary
  `POST /proposals/{id}/decide`. Approving does not apply anything on the server: the
  proposal becomes `approved` with `result: null`, which means "approved, the runner is
  carrying it out". A `push` proposal's payload carries the `commit` that was shown; the
  runner pushes that commit and no later one.
- The runner reports with `POST /proposals/{id}/result`: `{ result }` (`{ commit }` for a
  push, `{ url }` for a pull request) or `{ error }`, which turns the proposal `failed` with
  the error as its note. Only the run's runner may, only for these two kinds, only while the
  proposal is `approved` with no result yet; also after the run has ended.
- `settle` (the desktop app's call) is refused for a headless runner's run, and `decide` is
  refused for an interactive runner's `push` / `pull_request`, as before.
