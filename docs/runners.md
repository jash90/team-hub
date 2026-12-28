# Runners: where the work is carried out

Two kinds of work need a repository on disk: **agent runs** that work in code
(`docs/agent-runs.md`) and **test jobs** (`docs/e2e-jobs.md`). The server never does either.
A **runner** does: a machine that has signed in with somebody's API token, or, when it is
shared, with a credential of its own, holds the repositories, and asks the server for work.

| Runner | What it is | `interactive` | Whose resources |
|---|---|---|---|
| The desktop app | Somebody's computer, with the person at it | `true` | That computer's CPU, memory and disk; the person's own model sign-in |
| The cloud runner (`docs/cloud-runner.md`) | A container: a service next to the server, or an organization's own anywhere | `false` | The container's; the model key set on it, or each person's own when it is shared |

A runner has one stable id (per installation) and uses it for both kinds of work. The web
interface and the desktop app show the same list and the same runs and jobs: both read the
server, and the server announces every change.

## Who can run what

The Runners page guides each person to what they can run (TEAM-172, `web/src/runner-guide.ts`):
the desktop app first, then a container, which differs for the instance's administrator, an owner
of the organization and a member.

| Runner | Signs in with | Agent runs it takes | Test jobs it takes | Model key of agent runs |
|---|---|---|---|---|
| The desktop app | anybody's API token | its person's, and anybody's marked as shared, in projects it has a clone of | those sent to it by name; the queue's once its person turns that on | none: its person's own sign-in to Claude or Codex |
| A container with `RUNNER_SHARED=0` and `ANTHROPIC_API_KEY` | anybody's API token | its person's, and anybody's sent to it by name or marked as shared; Claude Code with Anthropic alone | any not sent to another runner, in projects its person can edit (an owner's: every project), except those on somebody's own sign-in | the container's, for everybody's |
| The same without `ANTHROPIC_API_KEY` | anybody's API token | none | the same | |
| A shared container | a credential of its own (below), or the API token of an owner of the organization | none (403) | anybody's, as above | |
| A shared container | a credential the instance's administrator lets take agent runs, or that administrator's API token | anybody's whose requester stored the key of the run's provider | anybody's, as above | the requester's (Settings → My keys) |

- An organization on somebody else's instance therefore runs a container of its own with
  `RUNNER_SHARED=0`. That one never sees a personal key, but its queue is not everybody's: a run of
  somebody else has to name it or be marked as shared.
- A service only works on a run that names its repository (TEAM-227). One that names none gets the project's
  repository when exactly one is connected, as the service takes it or as it is sent there by name. With none
  or several connected the service is not given it, and sending it there by name is refused: it waits for
  somebody's computer, which finds the clone by the project. So does a custom run the server's own agent can
  carry out: that one is left to the server. What a service clones with is under "Git access per runner kind"
  below.
- What runs on a runner is not in the organization's monthly cap (Settings → AI agents): the key in
  a container needs a limit set at Anthropic. An exploration on the organization's own model is
  (below).
- No runner is needed for what the server does itself, on the organization's key: refining, breaking
  down, summarising, triage and turning a description into issues.

## Being there

| Work | How a runner says it is there |
|---|---|
| Agent runs | `POST /api/m/agents/runners/heartbeat` (as before) with `interactive`, `pinnedOnly`, `engines` |
| Test jobs | Every `POST /api/m/e2e/jobs/claim` counts; it carries `runnerId`, `runnerName`, `interactive`, `version`, `pinnedOnly` |

`pinnedOnly: true` means "give me only what was sent to me by name". The desktop app takes
test jobs this way unless its owner turns on taking the team's queue: running a suite is
running a repository's code on that person's computer, so it happens when they asked for it.

A runner is **online** while it was heard from in the last two minutes.

**Engines** (TEAM-33, `docs/agent-runs.md` → "Engines"). An agent runner's heartbeat lists the
engines it runs, `engines: ["claude-code", "codex"]` or `[{ id, providers }]`, and it is offered
only runs for an engine and provider it announced. A runner that announces none, as every runner
from before engines, runs Claude Code with Anthropic, and takes exactly the runs it took before.
The desktop app announces each engine it has a helper for (`TEAM_HUB_SIDECAR_<ENGINE>`,
docs/sidecar-protocol.md), by id alone, each with its own provider (Claude Code: Anthropic, Codex:
OpenAI). A headless runner of somebody's own announces only Claude Code, whatever helpers it has:
its own key is an Anthropic one. A shared runner announces Claude Code with Anthropic, Z.AI and
OpenRouter (`{ "id": "claude-code", "providers": ["anthropic", "zai", "openrouter"] }`, TEAM-36)
and, where it has the Codex helper, Codex with OpenAI (`{ "id": "codex", "providers": ["openai"] }`,
TEAM-37; see "The model key on a shared runner"). A cloud runner's `RUNNER_ENGINES` narrows that list
(docs/cloud-runner.md → Engines, TEAM-40); one left with no engine sends an empty list, which is
not the absent one of a runner from before engines: it is offered no agent run. A run for an
engine that no connected runner announces stays queued, and its page says so.

**Codex on a person's own sign-in** (TEAM-100). The desktop app announces a third engine,
`codex-login` (shown as "Codex (ChatGPT)"), while the person is signed in to Codex in Settings →
Codex: Codex with OpenAI's models, run on that person's own Codex (ChatGPT) sign-in instead of an
OpenAI key. The server takes it only from a person's desktop app (a heartbeat with `interactive`
true and `shared` false; anyone else's announcement of it is dropped), and gives such a run only to
its requester's own desktop app: never to somebody else's computer, even when the run lets anyone's
runner take it, because that computer would run it on its own person's sign-in, and never to a
shared runner or one nobody sits at. Each turn gets a copy of the sign-in in a Codex home of the
thread's own, wiped when the turn ends (docs/sidecar-protocol.md → "The Codex helper").

Test jobs follow the same rule (TEAM-134): while it is signed in to Codex, the desktop app also names
`"explore-codex-login"` among the kinds of its test-job claims, and explores on that sign-in an
exploration its own person asked for on it (`modelSource: "codex-login"`, docs/e2e-jobs.md →
"Exploring the app"). Such an exploration must be sent to the requester's own desktop app by name, and
the server hands it to nobody else: not to somebody else's computer, a service of the requester's, or
the team's runner. While the sign-in is at its ChatGPT usage limit (TEAM-156) the app withholds
`"explore-codex-login"`, and the `codex-login` engine of agent runs, and says until when (`codexLimitedUntil` of its claims): the explorations sent to
it wait, a new one is still taken and waits too, and one that hit the limit before its report came is
given back to the queue (`POST /jobs/{id}/release`, docs/e2e-jobs.md → "Jobs, for runners"). The app hands `e2e explore` the sign-in's access token alone, never its refresh
token, in that process's environment only; nothing of the organization's (its key, its cap) is used.
That holds for what the app hands: outside the Linux sandbox (macOS, Windows, Linux without bwrap) a
test job runs as the person's own user with the app's state readable, so the job's code can read the
sign-in file, `<state>/codex-login/auth.json`, refresh token included.

The desktop app pauses the sign-in while it is at its ChatGPT usage limit (TEAM-156): when an
exploration on it reached the limit (docs/e2e-jobs.md → "Exploring the app"), or a Codex thread's turn
failed with it ("try again at Dec 19th, 2026 9:20 AM"). Until the limit resets (when Codex said no
time: an hour, then two, then four), it announces no `codex-login` engine and names no
`"explore-codex-login"`, at once rather than at the next heartbeat, and its test-job claims say until
when (`codexLimitedUntil`). Settings → Codex says so, with "Resume now"; signing out or in again ends
the pause too. It is kept in `<state>/codex-login/limited-until`.

**Claude on a person's own subscription** (TEAM-157). The desktop app also explores on its person's
Claude subscription: the Claude Code login of that computer, while it is a subscription and not an API
key. It then names `"explore-claude-login"` among the kinds of its test-job claims, and `GET
/api/runners` lists `"claude-login"` among the `engines` of its e2e work. An exploration its own
person asks for on it (`modelSource: "claude-login"`, docs/e2e-jobs.md → "Exploring the app") must be
sent to that desktop app by name, and the server hands it to nobody else, by the same rule as Codex:
not to somebody else's computer, a service of the requester's, or the team's runner, and not to an app
that holds only a Codex sign-in. A scheduled exploration never runs on it. The login stays in the
desktop app, which runs the model for the job; nothing of the organization's (its key, its cap) is
used. One that reaches the subscription's usage limit before its report came is given back to the
queue, as one on Codex is.

On the desktop app the login never reaches the job: the app runs a helper of its own for it
(`claude-explore-main.ts`, beside the agent's helper in the agent runtime) with the person's own
environment minus keys, tokens, base URLs and other providers' variables, on a loopback port with a
bearer token for that job alone, which only `e2e explore` gets (`TEAM_HUB_CLAUDE_BRIDGE`, masked in the
log). Whether the login is a subscription is asked of Claude Code at the start and every 30 minutes,
without a message, so it costs nothing; an API key, no login, or the subscription paused at its usage
limit (kept in `<state>/claude-login/limited-until`) withholds the kind. Settings shows "Claude
subscription for explorations: available / not signed in / limited until <time>". The details:
docs/e2e-jobs.md → "Exploring the app" → "On the requester's own Claude subscription, in the desktop
app".

## The list

`GET /api/runners` (any signed-in person): your own runners, and other people's while they
are online, of the organization you are signed in to. Modules contribute what they know
(`Module::runners`); the core merges by id.

**A runner works for one organization:** the one of the token it signs in with. It is
listed, can be named in `onRunner`, and counts as able to list a project's tests only in that
organization; elsewhere, naming it in `onRunner` answers like naming a runner that never
connected. Its claims are offered work in that organization's projects only. **A runner id is
its organization's** (TEAM-62): two organizations may each have a runner called `ci`, and one
machine that signs in with a token of each is a runner in each, under the same id. Within one
organization an id belongs to the person whose token used it first; anybody else using it there
is refused (409). A runner with a credential of its own is given its id by the server, which nobody
else's token may use, and refused any other (409). Runners that were connected before keep their ids, in the organization they
last worked for, and need no new version. When a person leaves an organization or is removed
from it, their runners there go with their membership (and their API tokens there with it);
their runners elsewhere stay. A
company that wants a cloud runner gets one of its own (`apps/runner/README.md` → For one
organization on somebody else's instance).

```ts
type Runner = {
  id: string; name: string;
  userId: number | null;        // whose it is; null for one with a credential of its own
  interactive: boolean;         // somebody's computer (true) or a service (false)
  shared: boolean;              // a service that works for everyone, with each person's own keys
  online: boolean; lastSeenAt: string; version: string | null;
  work: RunnerWork[];           // one entry per module that knows it
};
type RunnerWork = {
  module: string;               // "agents" | "e2e"
  what: string[];               // agents: the run kinds it takes; e2e: ["tests"], plus "test lists" for a runner that
                                // lists a branch's tests and finds its suites itself (claim `kinds` with "list" and "suites"),
                                // and "explorations" for one that explores an app (claim `kinds` with "explore", TEAM-25;
                                // runners deployed before it do not say so, and explorations wait until a runner is updated);
                                // a runner that also names "scenarios" verifies the tests made from an exploration
                                // (TEAM-30, `docs/e2e-jobs.md` → "Scenarios from an exploration"), and such jobs wait for one
                                // "own suites" for one that names "own-suite": it explores and verifies in team-hub's own suite
                                // where the repository has none or there is none (TEAM-24, `docs/e2e-jobs.md` → "Without a
                                // suite in the repository"); such jobs wait for one
                                // "scenario runs" for one that names "scenario-run" and "own-suite": it runs a scenario composed in
                                // team-hub (TEAM-84, `docs/e2e-jobs.md` → "Running a scenario"); and "scenario files" for one that
                                // also names "scenario-files": it downloads the test files a scenario's upload steps use into
                                // team-hub's own suite (TEAM-89, `docs/e2e-jobs.md` → "Test files"); a scenario with test files
                                // waits for one
  projects: string[] | null;    // project keys it works for; null: any it may edit
  pinnedOnly: boolean;
  online: boolean; lastSeenAt: string;
  active: { title: string; href: string }[];   // what it is carrying out now, with a page to open
  engines: string[];            // agents: what it runs, as `engine/provider` pairs (TEAM-39); e2e: "claude-login" while it explores on its person's Claude subscription (TEAM-157); empty for work without engines
};
```

## Sending work to one runner

Both `POST /api/m/agents/issues/{key}/runs` and `POST /api/m/e2e/projects/{key}/jobs` take an
optional **`onRunner`**: a runner's id. The run or job then waits for that runner and is
offered to nobody else; without it, any runner that fits takes it, as before.

- The runner must be known to that module and take that work in that project, else 400; an
  agent runner must also announce the run's engine with its provider.
- A person's computer (`interactive`) takes work by name only from its owner: 403 for
  anyone else. A service takes it from anyone who may start that work in the project.
- The runner being offline is not an error: the work waits, and the page says for whom.
- A run or job pinned to a runner stays pinned when the runner stops answering and it is
  queued again. To move it, cancel it and start another.
- A runner whose own credential is gone never comes back (below), so work cannot be sent to it (400), and
  what was sent to it ends as failed.

`AgentRun.onRunner` / `E2eJob.onRunner` hold the id (`null` when not pinned), and
`onRunnerName` the name it had when the work was sent.

This is how a person chooses whose resources are used: "this computer" in the desktop app
pins to the app's own id; "Cloud runner" pins to the service; "any" leaves it to the queue.

## Shared runners, people's own keys and git access

A cloud runner has no GitHub token of its own: `GITHUB_TOKEN` is not read any more (it is
still removed from the runner's environment, and the log says to remove it). Git access
comes from team-hub with each piece of work a headless runner claims, through the GitHub
App (Settings → GitHub). The desktop app is given nothing: it uses the person's own git
sign-in. A runner that is the team's (shared) also has no model key of its own: each person
stores **their own** in team-hub, and a shared runner works on a person's run with it.

**A person's keys** (Settings → My keys; `GET /api/me/keys`, `PUT` / `DELETE
/api/me/keys/{name}`). Modules say which keys exist (`Module::personal_keys`); today one model
key per provider a runner's engine can use (TEAM-34, `AgentProvider::personal_key`):

| Name | Used for |
|---|---|
| `anthropic_api_key` | Anthropic models, for that person's agent runs on a shared runner (a run that asks for no provider). Their runs are billed to them |
| `openai_api_key` | OpenAI models (Codex), for that person's agent runs on a shared runner |
| `openrouter_api_key` | Models through OpenRouter, paid with that person's OpenRouter credits. Its hint says that Claude Code is reliable there only with Anthropic models served by Anthropic (an account restricted to Anthropic, or a preset that is) |
| `zai_api_key` | GLM models of Z.AI. Its hint asks for a key the Z.AI console labels Standard, not a Compatible key and not a GLM Coding Plan key (docs/engines-and-providers.md, "Open points for the owner") |

A key is encrypted at rest with the instance key. No route gives it back: a page sees
whether it is set and its last four characters. It leaves the server in one place only,
the answer to a shared runner that claims that person's work. Keys are set and removed in
a signed-in browser session, not with an API token. (The personal key `github_token` of
earlier versions is gone; stored values were deleted.)

**The model key on a shared runner.** The claim's answer of a shared runner carries the
requester's key for the run's provider, and no other provider's:

```ts
credentials.modelKey: {
  provider: 'anthropic' | 'openai' | 'openrouter' | 'zai'; // the run's provider (see docs/agent-runs.md → "Engines")
  apiKey: string;
  baseUrl?: string;   // where the run's engine reaches the provider, when not the engine's own default
}
credentials.anthropicApiKey?: string; // the same key again, for an Anthropic run only: what runners from before TEAM-34 read
```

`baseUrl` is the provider's Anthropic Messages endpoint for Claude Code: `https://api.z.ai/api/anthropic`
for Z.AI ([Z.AI: Claude Code](https://docs.z.ai/devpack/tool/claude)) and `https://openrouter.ai/api`
for OpenRouter ([OpenRouter: Claude Code integration](https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration));
none for Anthropic and for Codex with OpenAI, which use their engine's default. If the key is gone by
the time the runner is handed the run (removed after the claim), the claim answers 409 and the run ends
as failed with where to set the key. The desktop app is never handed a key (see below).

The runner gives the engine's helper that key for that run alone, in its environment (never in
a file, and never in the start message), as the engine and the provider need it (TEAM-36 and
TEAM-37, `apps/desktop/core/src/providers.rs`; the evidence is in docs/engines-and-providers.md →
"The twelve pairs"):

| Engine, provider | Variables the helper is given |
|---|---|
| Claude Code, Anthropic | `ANTHROPIC_API_KEY` = the key; `ANTHROPIC_BASE_URL` only as the runner's own environment has it (its proxy to Anthropic, say), or `baseUrl` if the server ever sends one |
| Claude Code, Z.AI or OpenRouter | `ANTHROPIC_BASE_URL` = `baseUrl` (without one: `https://api.z.ai/api/anthropic`, `https://openrouter.ai/api`), `ANTHROPIC_AUTH_TOKEN` = the key, `ANTHROPIC_API_KEY` = empty, `ANTHROPIC_DEFAULT_FABLE_MODEL`, `_OPUS_`, `_SONNET_`, `_HAIKU_MODEL` and `CLAUDE_CODE_SUBAGENT_MODEL` = the run's model, `ENABLE_TOOL_SEARCH` = `false` |
| Codex, OpenAI | `CODEX_API_KEY` = the key ("set `CODEX_API_KEY` only for the Codex invocation that needs it", [Codex: non-interactive mode](https://learn.chatgpt.com/docs/non-interactive-mode)); `OPENAI_BASE_URL` only as the runner's own environment has it |

For Z.AI and OpenRouter these are set last, over anything the runner passes on from its own
environment: the runner's `ANTHROPIC_BASE_URL` never takes such a run's key elsewhere. A `baseUrl`
must be `https://` (plain `http://` only to the runner's own machine), or the run does not start.
The address is parsed as a URL and its host compared (`localhost`, `127.0.0.1` or `[::1]` for plain
`http://`), never a prefix of it: an address with a user name or password
(`http://localhost:x@evil.example/` names the host `evil.example`), a backslash, whitespace or a
control character, or any other scheme is refused (TEAM-99).

The run's model is the provider's own id: a run that names none gets the provider's default
(`glm-5.4` on Z.AI, `anthropic/claude-sonnet-5.5` on OpenRouter, the server's defaults), and an
alias of Claude Code (`sonnet`, `opus`, `best`, `default`, `opusplan`, …, in any case) means that
default too. The helper is given that model as the thread's own, every alias and a subagent's model
resolve to it, so nothing reaches Z.AI or OpenRouter as a Claude id or an alias. The thread keeps
that model, and the run reports it to the server (`PATCH /runs/{id}`, `model`): a run that asked for
`sonnet` on Z.AI is recorded with `glm-5.4`, the model it really used (TEAM-99). A Claude id on a Z.AI run, and
on OpenRouter anything but an `anthropic/…` (or `~anthropic/…`) id, ends the run with what to ask for
before any helper starts: Claude Code on OpenRouter is "only guaranteed to work with the Anthropic
first-party provider". An OpenRouter preset (`anthropic/…@preset/<slug>`) can be named in the run's
model; a preset slug kept with the person's key is not built (see docs/engines-and-providers.md).

A key for another provider than the run's is never used, a Claude Code run for a provider Claude
Code cannot use (OpenAI) gets no key, and a Codex run gets an OpenAI key alone (a Z.AI, OpenRouter
or Anthropic key would be sent to OpenAI): each ends with the reason before any helper starts. So a
shared runner announces Claude Code with its three providers and, when it has the Codex helper,
Codex with OpenAI, whatever other helpers it has, so that it is offered no run it cannot give a key
to; a run for another engine that still reaches it gets no key and does not start.

The desktop app and a runner of somebody's own are handed no key: the first runs Claude Code on the
person's own Claude sign-in, the second on its own `ANTHROPIC_API_KEY`, which is never given to
another engine's helper. They announce their engines by id alone (the server reads Claude Code as
Anthropic; a runner of somebody's own announces only Claude Code), and a Z.AI or OpenRouter run that still reaches one
fails before any helper starts: with the person's sign-in, the provider's address would be handed
their Claude credentials.

What the agent's commands see. Claude Code calls the model itself, so the key is in its own
environment. A command under the sandbox does not see it: the helper has Claude Code unset
`ANTHROPIC_AUTH_TOKEN` and `ANTHROPIC_API_KEY` before each sandboxed command
(`sandbox.credentials.envVars`, mode `deny`, https://code.claude.com/docs/en/sandboxing, "Protect
credentials"). A command in an unconfined shell inherits it, `ANTHROPIC_AUTH_TOKEN` as it inherits
`ANTHROPIC_API_KEY` for an Anthropic run: that setting covers sandboxed commands only, and the one
that covers every command, `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1`, on Linux will not start without
bubblewrap, the very thing an unconfined shell stands in for. That shell is the runner owner's choice
(`RUNNER_ALLOW_SHELL=1`) where there is no sandbox, and is accepted as such. The security suite checks
that an unconfined shell sees the key there and in no other variable, that no other credential is,
and that a sandboxed one does not see it where the host has a sandbox (without one that turn fails
closed; `apps/desktop/core/tests/support/helper_suite.rs`, Environment).

Cost: the `costUsd` a runner reports is the Agent SDK's own estimate, from a price table bundled
with it. It does not know GLM ids, and knows OpenRouter ids only where they match a Claude model,
so for Z.AI and OpenRouter runs it is not to be trusted (docs/engines-and-providers.md, "Known
limits"); the server does not price runner runs itself yet.

**Git access per runner kind.** The claim's answer of a headless runner (not
`interactive`) carries `credentials: { anthropicApiKey?: string, modelKey?: { provider, apiKey,
baseUrl? }, githubToken?: string, githubTokenExpiresAt?: string, gitBase?: string, commitAuthor?: {
name, email } }` (`commitAuthor` with agent runs only):

| Runner | Work | `githubToken` |
|---|---|---|
| Shared | anyone's | an installation token of the App for the work's repository alone (`contents: write`, about an hour) |
| Somebody's own, not interactive | their own (they requested it) | their own user token from their linked GitHub account (Settings → Profile) |
| Somebody's own, not interactive | anybody else's (pinned to it, or shared work) | an installation token for the work's repository alone: the requester's token never reaches somebody else's machine |
| Interactive (the desktop app) | any | nothing: the person's own git sign-in |

When none can be given, the claim answers 409 and the run or job ends as failed with the
reason: no App installation reaches the repository (connect it through the App), the owner's
GitHub account is not linked (link it in Settings → Profile). Nothing falls back to a key of the runner's own.
`gitBase` is where the work's repository is cloned from as `<gitBase>/owner/name.git`: the
GitHub address the instance's app was made on; without it the runner uses its own
`RUNNER_GIT_BASE`. The runner gives the token to that address alone, for that run's or job's
git commands only, and writes it nowhere.

`POST /api/m/agents/runs/{id}/git-token` gives the headless runner holding an unfinished run
a new `{ githubToken, githubTokenExpiresAt?, gitBase?, commitAuthor }` the same way: before the one it holds
runs out (within ten minutes, before a fetch or a push), and on a runner of somebody's own
after a restart lost it. Any other caller, and an interactive runner, is refused (409), as
is the owner's own run once they unlinked their account.

**Whose the commits are** (TEAM-225). Nobody sits at a headless runner and its git knows nobody, so the
server says with an agent run whose its commits are: `commitAuthor`, the person who requested the run. The
address is the noreply one GitHub gives the account they linked
(`<id>+<login>@users.noreply.github.com`), by which GitHub shows the commits as theirs. Without a linked
account, and for somebody whom one organization's identity provider signs in, it is
`<user id>@users.noreply.<this server's host>`, which no mail reaches. The address of their TeamHub account is
never used: the history of a repository shows it to everybody who can read that. The runner is author and
committer as that person, both where it commits for the agent (`commit_changes`) and in the agent's own shell,
through `GIT_AUTHOR_*` and `GIT_COMMITTER_*`, which count more than a name the agent makes up. Whom the
runner's keeper set git up with (`GIT_AUTHOR_NAME` and `GIT_AUTHOR_EMAIL` in its environment, or git's global
configuration) goes before the requester. With a server that does not say, it is `TeamHub
<team-hub@localhost>`. The server tells the desktop app nothing, as git on somebody's computer knows whose it is:
the app asks git for the thread's clone and hands the name to the agent's shell the same way, because Codex's
sandbox closes the person's `~/.gitconfig` to it (TEAM-237).

**Pull requests** an agent opens through the server (`POST
/api/m/github/issues/{key}/pull-request` with the run's `runId`) are opened in the name of
the person who requested the run when their GitHub account is linked: the server uses their
user token, which stays on the server. Without a linked account, or without `runId`, the
App's installation token opens it. A runner with a credential of its own opens one only for
a run it holds, and always as the App.

**A shared runner** is one that says `shared: true` when it announces itself (heartbeat,
and the test-job claim) and is not `interactive`. Who may run one depends on what its work
hands it:

- **Test jobs:** a credential of its own (below), or a token of an owner of the runner's
  organization or of the instance's administrator. A test job hands the runner the project's secrets, the logins and passwords of
  its test accounts (as `E2E_USER_<NAME>_USERNAME`/`_PASSWORD`, TEAM-89) and an installation token
  of the organization's GitHub App, which its owners hold anyway, and nobody's own key. It is
  checked on every claim, so a runner stops being shared once its person stops owning.
- **Agent runs:** a credential the instance's administrator lets take them, or that
  administrator's own token (`user.role`), not an owner's. An
  agent run hands the runner the requester's own model key for the run's provider, which a person keeps on
  their account for every organization they are in, and the model's address is the runner's to
  choose: an owner's shared runner could collect the keys of everybody in the organization.
  Every claim checks it again; a runner whose person no longer administers the instance stops
  being shared.

For such a runner:

- It is offered anyone's queued runs and jobs in the projects it works for, not only its
  owner's and the ones marked as shared, and it can be named in `onRunner` by anyone who
  may start that work.
- An agent run is offered to it only when its requester has stored the key of the run's
  provider (`anthropic_api_key` for a run that asks for none), and only for an engine and
  provider it announces (`docs/agent-runs.md` → "Engines"). A run whose requester has no such
  key waits for another runner, or for the key. Naming it in `onRunner` without the key, or
  starting a run on one's own shared runner (`runnerId`) without it, is refused (409) with the
  provider and where to set the key: "A shared runner works with your own model key; add your
  Z.AI API key in Settings → My keys first". The web's launch form says so before a run is sent.
  The model key is the requester's (for a scheduled task: of the person the task runs as), in
  that one helper process's environment, written nowhere.
- A repository's clone is shared between people on the runner. Before each use the runner
  fetches with the token that came with the work, and the work fails with the reason when
  that token cannot read the repository.

`Runner.shared` says so in the list, and the pages show it.

**The organization's model key** (TEAM-27). An exploration (`docs/e2e-jobs.md` → "Exploring the
app") is handed the model and key an owner set in Settings → AI agents, for the provider chosen
there, in the claim's `model`, once an owner turned on "Hand the {provider} key to the runners of
explorations" there (off until then, also for a key set before; for the key of the provider
explorations ask when it was turned on, TEAM-12), and only to a runner that names
`"org-model"` in its claim's `kinds`: a shared one, somebody's own, or the desktop app. Any runner
whose person can edit the project, in its organization, is offered the job, so any such member can
receive the organization's key in plain text with their own token and use it outside team-hub and
its cap: the setting says so, the owner who turns it on accepts that, the audit log names every
handover (`secret.handed`: job, runner,
provider, model), and what the model cost counts toward the organization's monthly cap. The runner
puts the key in the environment of `e2e explore` alone, never in a file, and masks it in the log.
The verification of the tests made from an exploration (a `scenarios` job, TEAM-30) is handed the
key the same way, and the runner puts it in the environment of that job's `e2e run` alone.
That process runs the repository's code (the suite's config, setup tests and fixtures), which can
read the key and send it anywhere: an exploration with the organization's key belongs on a ref whose
code the organization trusts.

**An exploration's steps and time limit** (TEAM-133). An exploration that names `maxSteps` or
`timeoutMs` (`docs/e2e-jobs.md` → "Exploring the app") goes only to a runner that names
`"explore-budgets"` beside `"explore"` in its claim's `kinds`, and sending one by name to another
runner is refused (400): an older one would drop both and explore 8 steps and 10 minutes. It adds no
word to `RunnerWork.what`: an older runner still takes every other exploration, and only those wait
for an updated one. Such a job may take longer than the project's `timeoutMinutes`: its runner stops
it at the exploration's time limit in whole minutes and 15 more, when that is longer.

## A shared runner's own credential

A shared runner signs in with a credential of its own (TEAM-221): `thr_…` in its `TEAM_HUB_TOKEN`,
so nobody makes an account for it or hands it a person's API token. An owner of the organization
makes it on the Runners page, in a signed-in browser session. It is shown once, and only its hash
is stored. API tokens (`th_…`) go on working as before, and a runner of somebody's own has only them.

- **It works for one organization and in nobody's name.** It reaches every project there, on the
  routes a runner needs and no others (401, as for an unknown token), and changes only the runs and
  jobs it holds. The server's MCP endpoint offers its agents the tools that read. Git access and pull
  requests go through the GitHub App, also for work asked for by whoever made the credential.
- **For test jobs alone, until the instance's administrator lets it take agent runs too**, because a
  run hands the runner its requester's own model key. One for test jobs alone is never handed a
  person's key; the organization's own it is, with an exploration, as an owner's shared runner is (above).
- **`GET /api/runner` says who it is**: `{ id, name, agentRuns, organization: { id, name } }`. The
  runner asks at every start and every half minute, goes by the id in the answer and keeps it in
  memory only; the id on its volume waits for a person's token. So what the credential may do changes
  while the runner works, without a restart.
- **It gets no live stream**, which is a person's: it looks for work every few seconds.
- **It works while whoever made it is an active owner.** From the next request on it is refused when
  they no longer are, when they set a new password through a link, when it is revoked, and when the
  organization is suspended or waits for its deletion. The runner then says so once in its log, stops
  its threads and its test job without sending a result, forgets the keys it was handed, and asks again
  every half minute. A run it held goes back to the queue after ten minutes, one that waits for a
  person's answer or decision only once it has that, a job it held fails, and what was sent to it by
  name waits, as whoever made the credential may own the organization again. When only agent runs are
  taken back, it stops those threads and goes on with test jobs.
- **Once the credential is gone, so is the runner** (TEAM-230): when it is revoked, when whoever made it
  leaves the organization or sets a new password through a link, and when the identity provider their
  session came from is removed. A new credential makes a new runner. The old one is not listed any more and
  work cannot be sent to it. Within half a minute a run it took from the queue goes back there, and what was
  sent to it by name ends as failed and says why, a run that waits for a person's answer too; its requester
  is told and starts it again on another runner. The job it was on fails.
- **Accepted again while a run is still its own**, it ends that run as failed, because the keys are gone,
  and the requester starts it again.

**Switching a runner that signs in with an API token.** It becomes a new runner, so do it while it
carries out nothing:

1. Update the server, then the runner. An older runner is refused with a credential, and an older
   server does not know them: the runner's log then says to update the server.
2. Make the credential, and let it take agent runs if the runner took them.
3. Set `TEAM_HUB_TOKEN` to it, remove `RUNNER_SHARED` if it is there, and start the runner again on the
   same volume. Its clones stay; its id is new.
4. Send again what was sent to the old one by name, after cancelling it, and choose the new one in the
   scheduled tasks that name the old. A run it was still working on goes back to the queue after ten
   minutes.
5. Revoke the API token, and remove the account if it was made for the runner alone.

## What the desktop app does with this

The app's window shows the server's web interface (the tracker) beside the app's own panel
of threads, so the pages below are the same pages there. Inside the app the web interface
knows which runner the app is (`web/src/desktop.ts`): where a runner is picked, this
computer comes first and is called "this computer".

- **Runs started in the app are carried out by the app**, on the computer: an agent thread
  is created already claimed by the app's runner id (as before), and a test run is a job
  pinned to it. Nothing of that uses the server's or the cloud runner's CPU; the server
  only stores what comes back (events, the report, videos, screenshots).
- **Recordings** of the app's test jobs stay in its data folder, `recordings/<job>/<n>.<ext>`
  (TEAM-137), and a lighter copy of each goes to the run on the server too, so it can be watched
  there (TEAM-161; *Also send recordings to the server* in Settings, on by default). Recordings kept
  while that was off, or from before 0.7.7, are sent afterwards from the *Recordings* card in
  Settings (*Send recordings to the server* beside each job) or with `hub recordings list` and
  `hub recordings upload <job>` / `--all`; only the person whose app ran the job can, and only
  once it has ended. Each file sent is noted in `recordings/<job>/.sent`, and one that can never go in `.left-out`,
  so nothing is sent or offered twice.
  ffmpeg is looked for as `TEAM_HUB_FFMPEG`, then on the `PATH` the app took from a terminal, then
  in `/opt/homebrew/bin` and `/usr/local/bin`; without one the original goes when it fits.
- The app can also hand either to another runner: the same `onRunner`, picked from the
  list. It then follows the run or job like the web does.
- The app's bar has Tracker, Threads and Repositories. **Runners** and **Tests** are the
  web's own pages inside the Tracker tab, with this computer marked and offered first; *Run
  tests* there asks for a branch, has its tests listed by a runner, then runs the ones ticked
  (`docs/e2e-jobs.md` → "Listing a branch's tests").
- The work queue shows runs wherever they are carried out, each with its runner's name.

## Two processes on one data folder

The desktop app, `hub-dev-server`, `hub tests run` and `hub-runner` keep test jobs under one
data folder (`TEAM_HUB_DESKTOP_DIR`, or the app's own), each job in `jobs/<id>`. A process that
starts clears the folders an earlier run left there, but never one a job is running in: each
job holds a lock, `job-locks/<id>.lock`, from its claim until its folder is removed (TEAM-154).

- A folder whose lock another process holds is left alone, and the starting process says so
  in its log: "A job of another TeamHub process is running in jobs/<id>; left alone".
- A folder whose lock nobody holds was left by a crash (the system lets go of a lock when its
  process dies): it is removed, with its lock file.
- If two servers hand the same job id to one computer, the second process to claim it fails the
  job with "Job <id> is already running on this computer in another TeamHub process" and does
  not touch the folder.
- `hub-dev-server` takes no test jobs unless it is started with `--test-jobs`: it is the same
  runner as the app on the same folder, and a job it took would end with it at Ctrl-C.
- `hub tests run` makes a job runner only with `--here`.
- The data folder has to be on a local disk: a network folder may not honour the locks.
- A copy from before 0.7.6 still clears every job folder when it starts. Update every copy on
  a computer (the app, `hub`, `hub-runner`) before relying on this.
