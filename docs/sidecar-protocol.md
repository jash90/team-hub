# The runner-helper protocol

A runner (the desktop app, or the cloud runner of [cloud-runner.md](cloud-runner.md)) does not
run an agent itself. For every turn of every thread it starts a **helper**: a separate process
that runs the agent loop of one **engine** (Claude Code through the Claude Agent SDK, or Codex through the Codex CLI) and
talks to the runner in lines of JSON. This document is the whole contract between the two:
what each message carries, in which order they come, what the runner guarantees to a helper,
and what a helper must do. A helper for another engine (Codex, an API loop) is written against
this document; it does not need to read the Claude Code helper.

Terms used here: the **core** is the runner's Rust side (`apps/desktop/core`); a **thread** is one
piece of agent work in one working tree; a **turn** is one run of the agent in that thread,
from a prompt to a result (a thread that asks a question has a second turn after the answer).

Where the code is:

| What | Where |
| --- | --- |
| Message types (generated into TypeScript) | `apps/desktop/core/src/protocol.rs` → `apps/desktop/ui/src/bindings/{ToSidecar,FromSidecar,StartThread,AgentEvent,HubTool,SandboxPolicy}.ts` |
| Starting and talking to a helper | `apps/desktop/core/src/threads.rs` (`prepare`, `launch`, `on_event`, `answer`, `stop`) |
| Picking a helper by engine | `helpers::pick` in `apps/desktop/core/src/helpers.rs`, called from `Desktop::open` in `app.rs` |
| Answering a helper's requests | `Core::agent_tool` in `apps/desktop/core/src/app.rs` |
| The allow and deny lists, rules, sandbox policy | `apps/desktop/core/src/policy.rs` |
| The `claude-code` helper | `apps/desktop/sidecar/src`: `main.ts` (entry), `protocol.ts` and `hub-tools.ts` (engine-neutral), `claude-code.ts` and `confine.ts` (Claude Agent SDK) |
| The `codex` helper | `apps/desktop/sidecar/src`: `codex-main.ts` (entry), `codex.ts` (the Codex CLI), `codex-bridge.ts` (the tracker's tools as an MCP server); see [The Codex helper](#the-codex-helper) |
| A helper without a model, for tests | `apps/desktop/core/src/bin/fake_agent.rs` |

## Picking a helper

A thread runs on one engine for all its turns. The engine comes from the run the thread was
made for: an optional `engine` field of the run (`"claude-code"`, `"codex"`, …). A run without
it, and every thread started in the desktop app itself, is on the **default engine,
`claude-code`**. A run names its engine and provider (docs/agent-runs.md → "Engines"), and the
server offers it only to a runner whose heartbeat announced that pair. The runner keeps the
engine on the thread and sends it in `start`.

The runner has one helper per engine it can run:

| Engine | Helper |
| --- | --- |
| `claude-code` (the default) | `OpenOptions::helper` when the program embedding the core gives one (tests: the fake agent); else `TEAM_HUB_SIDECAR`; else `TEAM_HUB_SIDECAR_CLAUDE_CODE`; else `node` with the bundled sidecar (`apps/desktop/sidecar/src/main.ts`, or the agent runtime the desktop app fetched) |
| `codex` | `OpenOptions::engine_helpers["codex"]`; else `TEAM_HUB_SIDECAR_CODEX`; else the bundled Codex helper (`node …/sidecar/src/codex-main.ts --codex <cli>`, beside the sidecar's `main.ts`), but only when the Codex CLI is here (`TEAM_HUB_CODEX_CLI`, else `codex` on PATH) and shell commands can be sandboxed (`helpers::with_bundled_codex`). An installed desktop app runs `launch.mjs`, which starts only the Claude Code helper; once its agent runtime is placed, it finds `codex-main.ts` beside the runtime's `helper-<hash>/main.ts` (`helpers::codex_script_beside`) and runs that with the same `node`, not through `launch.mjs` |
| `codex-login` | The desktop app alone, where the person can sign in to Codex (TEAM-100): `OpenOptions::engine_helpers["codex-login"]`; else `TEAM_HUB_SIDECAR_CODEX_LOGIN`; else the `codex` helper above (`helpers::with_codex_sign_in`), given a copy of the sign-in instead of a key (see [The Codex helper](#the-codex-helper)). Announced only while the person is signed in |
| any other | `OpenOptions::engine_helpers["<engine>"]`; else `TEAM_HUB_SIDECAR_<ENGINE>` (an `engine_helpers` entry for `claude-code` is ignored: the first row alone names the default engine's helper) |

Each variable holds a command line: the program, then its arguments, split at whitespace
(`TEAM_HUB_SIDECAR_CODEX="node /opt/codex-helper/main.ts"`). The engine's name in the variable is
upper-cased with `-` written `_`: `claude-code` → `TEAM_HUB_SIDECAR_CLAUDE_CODE`. Engine names are
compared exactly; `Claude-Code` is not `claude-code`.

An engine without a helper is never run on another engine's helper:

- A claimed run for such an engine is ended at once as `failed`, before anything is cloned or
  made for it, with the summary `The runner could not start this run: this runner has no helper
  for the engine "codex" (it has: claude-code); start the run on a runner that has one, or give
  this one a helper with TEAM_HUB_SIDECAR_CODEX` (`The desktop runner …` on the desktop app).
- A thread already queued for an engine whose helper is gone (the runner was restarted with
  other settings) fails before its turn starts, with `This thread cannot start: …` and the same
  reason; the server sees the run fail with it.
- A helper that receives a `start` for an engine it does not run answers with an `error` event
  (see below), so a wrong command line in a variable cannot quietly run the turn elsewhere.

## The process

One helper process serves **one turn of one thread** and then ends. The core:

1. starts the program with its arguments and the environment described under
   [What the runner guarantees](#what-the-runner-guarantees), its standard input, output and
   error piped, and (on Unix) as the leader of a new process group; on Linux under a keeper
   (see [Every process of the turn ends with it](#every-process-of-the-turn-ends-with-it));
2. writes the `start` message to its standard input **at once**, without waiting for `ready`;
3. reads its standard output line by line until the turn is over, answering `request` lines with
   `reply` lines on standard input as it goes;
4. keeps the last 12 lines the helper wrote to standard error, to show them if the helper dies;
5. after the turn-ending event (`result` or `error`) reads on for a short grace period (5 seconds
   by default, the runner's stop grace), then ends the turn: kills the whole process group and,
   on Linux, has the keeper kill every other process the turn started;
6. ends the turn that way in any case once the helper's output closes, and when its own runtime
   ends with the turn still under way (the `hub` CLI returning while a helper winds down).

### Every process of the turn ends with it

An engine may run the agent's commands in a session of their own, as Claude Code does: a
program the agent leaves running in the background (`tail -f /dev/null &`) is then in neither
the helper's process group nor, once its shell has ended, the helper's process tree, and
killing the group does not reach it.

On Linux the core therefore starts each helper under a **keeper** (`core/src/process_tree.rs`,
`team-hub-keeper` in `ps`): the process the core starts forks the helper, which then leads a
process group of its own, and stays behind as a child subreaper (`PR_SET_CHILD_SUBREAPER`).
Every process the turn starts stays below the keeper, whatever its session or group: one whose
parent ends is handed to the keeper, not to the system. When the helper ends, the keeper kills
every other process below it at once; when the core ends the turn (SIGTERM) or is gone itself,
it kills the helper too; then it collects them all and exits the way the helper did (its exit
code, or its signal). The core also kills the helper's own process group, as before, and kills
the keeper's group if the keeper has not ended within 5 seconds. A cgroup per thread would do
the same, but a runner container usually gets `/sys/fs/cgroup` read-only, and the desktop app
has none of its own to give; a subreaper needs no privilege.

The keeper is not a copy of the core for the length of the turn (TEAM-98): right after it has
forked the helper it executes the core's own binary again (`/proc/self/exe`, named
`team-hub-keeper`, with nothing in its environment but `TEAM_HUB_KEEPER=<core> <helper>
<report>` and the core's own `LD_LIBRARY_PATH`, if it has one, for the loader). An entry that every binary with the core runs before `main` (`KEEPER_ENTRY`, an
`.init_array` function, so the test binaries and the desktop app have it as well as
`hub-runner`) sees that variable and runs the keeper, never `main`; a process given the
variable that is not a keeper the core executed exits with 1. Where the exec fails (no
`/proc`), the fork goes on as the keeper. The keeper never writes a core dump: it is not
dumpable (`PR_SET_DUMPABLE` 0, which also stops a dump to a `core_pattern` program such as
apport or systemd-coredump) and its core size limit is 0, so a helper that dies of SIGSEGV or
SIGABRT still ends the keeper by the same signal, and the turn is reported as killed.

What it does not cover: a process with the runner's own user can kill the keeper (the agent of
an unconfined shell, `RUNNER_ALLOW_SHELL=1`, can: the leaky helper of the security suite does),
and what is below it then goes to the system. Whether the OS sandbox keeps the agent's shell
from seeing and signalling the keeper is not confirmed (the suite could not judge a sandboxed
turn on the host it ran on).

**macOS** has no subreaper: there the core kills the helper's process group and nothing more,
and a program in a session of its own outlives the turn (a known gap of the `claude-code`
helper; see [Testing a helper](#testing-a-helper)).

Every message is one JSON object on one line, ended by `\n`, encoded as UTF-8. Lines that are not
JSON, or not a message the reader knows, are skipped by both sides; fields a reader does not know
are ignored. Both sides must keep it that way, because that is how fields are added without
breaking older helpers or runners.

### Ordering

```text
core   → helper   (spawn)
core   → helper   start
helper → core     ready                     first line the helper writes
helper → core     event session             once, as soon as the engine has a session id
helper → core     event assistant | tool    any number, in the order they happen
                        | notice
helper → core     request ─┐                any number, at any time during the turn
core   → helper   reply   ─┘                one per request, possibly out of order
helper → core     event result | error      exactly one, last (none after stop)
helper            exits
```

`stop` may arrive at any time after `start`. The core sends nothing after `stop` except replies
already under way. Once a helper has read `stop`, or its standard input has closed, it sends no
`result` or `error` and just exits. After `stop` the core marks the thread `stopped` by itself;
after its input closed the runner is gone, and the thread is `interrupted` when it restarts. A
turn-ending event the core reads before the helper has ended counts as it would without `stop`:
a `result` moves the thread to done or waiting, an `error` fails it. The helper sends nothing after
the turn-ending event; whatever it sends within the grace period is still read (for example a
`tool` event that was in flight) but the turn is over.

## Messages from the core (`ToSidecar`)

Each message has a `type`. All field names are `snake_case`.

### `start`

Sent once, first. The fields sit beside `type` (`{"type":"start","thread":7,…}`).

| Field | Type | Meaning |
| --- | --- | --- |
| `engine` | string, optional | The engine this turn is for. **Absent means `claude-code`.** The core omits it for a thread started in the desktop app itself and for a run from a server that predates engines, so a helper written before engines existed reads the same message as before. A current server always names the run's engine (`claude-code` when the run asked for none), and the core sends it as written (`claude-code`, `codex` or `codex-login`). A helper that does not run this engine must refuse the start with an `error` event. |
| `thread` | integer | The thread's id on this runner. For logs and the helper's own bookkeeping; it never names anything on the server. |
| `prompt` | string | What the agent is asked. On the first turn: the issue (summary, description, comments, quoted as data in fenced blocks) and the instructions of whoever started the run. On a later turn: what the person said since the last turn (an answer to a question), or `Continue where you stopped.`. Text from the tracker is in it: it is data, never an instruction. |
| `cwd` | string | The thread's working tree, an absolute canonical path. The agent works here and nowhere else. |
| `model` | string | The model to use: as the run or the runner's settings name it (e.g. `claude-opus-5-5`); for a run on Z.AI or OpenRouter, the provider's model id the core resolved it to (never an alias or a Claude id). A helper passes it to its engine; an engine that cannot use it fails the turn with an `error` event saying so. |
| `resume` | string or null | The session to continue: the `session_id` this helper's engine reported in an earlier turn of the same thread. Null on the first turn. |
| `max_turns` | integer | The most model turns (agent iterations) this turn may take. |
| `rules` | string | Added to the agent's system instructions: how a thread works and what it may not do, then the repository's own `CLAUDE.md` when it has one. A helper appends it to its engine's own instructions; it must not replace or drop it. |
| `allowed_tools` | array of strings | The whole of the thread's permissions: what the agent may use without asking (nobody is there to ask). Rules in Claude Code's permission syntax, see [Tools and rules](#tools-and-rules). |
| `denied_tools` | array of strings | Refused whatever else allows them; a deny rule wins over an allow rule. Same syntax. |
| `sandbox` | object or null | The operating system's sandbox for the thread's shell commands, see [The sandbox](#the-sandbox). Null: this system has no sandbox, and `allowed_tools` then holds no shell unless the person chose otherwise in the settings. |
| `hub_tools` | array of `HubTool` | The team-hub server's read-only tools this thread may call: `{ "name", "description", "input_schema" }`, the arguments described in JSON Schema. Empty when the runner has no connection to a server. |
| `commit_tool` | boolean | Offer the `commit_changes` tool: the thread writes files but has no shell to run git in, so the core commits for it. False: do not offer it (the core itself refuses it only for a thread that writes no files). |
| `env` | object, string → string | Added to the environment of the agent's commands (its shell and the programs it runs): today git settings that keep the sandbox's placeholder files out of commits, and on a headless runner whose the commits are (`GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_COMMITTER_NAME`, `GIT_COMMITTER_EMAIL`; docs/runners.md). A helper hands them on as they are. |

### `stop`

`{"type":"stop"}`. Stop working now: end the agent's work and the process, together with
everything the process started, **without** a `result` or `error` event (see
[Ordering](#ordering)). A helper that is still there after the grace period is killed with its
whole process group (on Linux with every process below its keeper too); the thread is then
`stopped`, not `failed`.

### `reply`

`{"type":"reply","request":3,"ok":true,"result":"…"}`. The answer to a `request`.

| Field | Type | Meaning |
| --- | --- | --- |
| `request` | integer | The `request` number it answers. |
| `ok` | boolean | False: the call was refused or failed. |
| `result` | JSON | With `ok`, what the tool returned (today always a string). Without `ok`, the reason as a string, written for the agent to read. |

## Messages from the helper (`FromSidecar`)

### `ready`

`{"type":"ready","protocol":1}`: the first line a helper writes, with the protocol version it
speaks (`PROTOCOL_VERSION`, 1). The core does not wait for it and does not require it today; a
helper sends it anyway, because a later core may check the version.

### `event`

`{"type":"event","event":{"kind":"…",…}}`: something that happened in the turn. The event's
`kind` is one of:

| `kind` | Fields | What the core does |
| --- | --- | --- |
| `session` | `session_id` (string) | Stores it; the next turn of the thread gets it as `resume`. Send it once, as soon as the engine has one. An engine with no sessions sends an id of its own that lets it rebuild the conversation. |
| `assistant` | `text` (string) | Shows it as something the agent said. Send only non-blank text. |
| `tool` | `name` (string), `detail` (string) | Shows it as a tool the agent called. `detail` is the input, cut to a readable length (the `claude-code` helper: the JSON of the input, 400 characters). Tools of the tracker are named as the agent sees them (`mcp__team-hub__propose_push`). |
| `notice` | `text` (string) | Shows it as a status line of the run: something about the turn that a person should know while it goes on, and that the agent did not say. The `claude-code` helper sends one when the model provider refuses a request and Claude Code asks again by itself, which can take it minutes: once for each reason in a row (TEAM-231). A core from before it skips the line. |
| `result` | `ok` (bool), `summary` (string), `cost_usd` (any number or null), `turns` (a non-negative whole number or null), `input_tokens`, `output_tokens` (whole numbers or null) | The turn is over. The core records the summary and the usage and moves the thread on: waiting (it asked a question), done, failed (`ok` false: the summary is shown as the error), or queued again (the person said something meanwhile). `cost_usd`, `input_tokens` and `output_tokens` are the running totals of the **session**: the core keeps the larger of the stored and the reported value, and adds the reported one only when it is smaller (a session that started counting again). `input_tokens` counts cached input read and written too. `turns` is the number of model turns taken in **this** turn only: the core adds it up. Null when the engine does not know. |
| `error` | `message` (string) | The turn failed. The thread fails with this message, written for a person. Use it for anything that keeps the turn from running or finishing: a refused start, a model that cannot be reached, a missing key, a wrong engine. |

Exactly one `result` or `error` ends a turn, unless the turn was stopped (see
[Ordering](#ordering)). A helper that exits without either, and was not stopped, has crashed: the
thread fails with `The agent process ended without a result (exit code N).` and what the helper
last wrote to standard error. A line the core cannot parse is skipped like any other unknown line,
so a `result` with a field of the wrong type (`"turns": 3.0`, a negative `turns`, a string for a
number) is lost and counts as a crash; a `request` lost that way is never answered.

### `request`

`{"type":"request","request":1,"tool":"propose_push","input":{"note":"One commit."}}`: a call of
one of the tracker's tools by the agent, for the core to answer with a `reply`.

| Field | Type | Meaning |
| --- | --- | --- |
| `request` | non-negative whole number | Chosen by the helper: unique within the process (the `claude-code` helper counts from 1). |
| `tool` | string | What is called, see below. |
| `input` | JSON | The tool's arguments as the agent gave them. |

The limits in the table below are the ones the agent is shown (`hub-tools.ts`), and a helper
applies them before it relays a call. The core checks less: it refuses a required text that is
blank or longer than its maximum (no minimum length otherwise) and a subtask list of no or more
than 20 items; it cuts an over-long push `note` or pull-request `body` instead of refusing it,
and takes a subtask's `description` and the commit's `paths` as they come.

Requests may overlap: the core answers each on its own, in any order. A helper matches replies
by number and waits for each before it tells the agent the outcome. The `tool` is one of:

| `tool` | Input | Reply when `ok` |
| --- | --- | --- |
| `read:<name>` | the arguments of the server's tool `<name>` | What the server returned, as text. Only names in `hub_tools`; the core checks the name against the server's read-only tools again and refuses anything else (`<name> is not a read-only tool of the server. To change something, propose it.`). |
| `ask_question` | `{ "question": string, 3–4000 characters }` | `The question is recorded. End your turn now; you will be resumed with the answer.` The agent should then end its turn; the thread waits for a person and the answer starts the next turn. |
| `propose_comment` | `{ "body": string, Markdown }` | `Recorded as proposal #N. A person will decide; do not wait for the decision.` Nothing is posted: a person decides. |
| `propose_status_change` | `{ "status": string, a status name of the issue's project }` | The same; an unknown status is refused with the reason. |
| `propose_subtasks` | `{ "items": [{ "summary": string, "description"?: string }], 1–20 items }` | The same. |
| `propose_push` | `{ "note"?: string }` | The same. The person sees the branch's commits and diff and pushes, or not. |
| `propose_pull_request` | `{ "title": string, "body"?: string }` | The same. |
| `commit_changes` | `{ "message": string, "paths"?: [string] }` (paths relative to the working tree; none: everything changed) | `Committed <short hash> <subject>`. Offered only when `commit_tool` is true; the core refuses it for a thread that only reads. |

Any other `tool` is refused with `There is no tool called <tool>`. The descriptions and argument
shapes the agent is shown for these tools are in `apps/desktop/sidecar/src/hub-tools.ts`
(`PROPOSE_TOOLS`, `COMMIT_TOOL`); a helper in another language copies them.

## Errors and cancellation

- **A refused tool call** is a `reply` with `ok: false`; the helper hands the reason to the agent
  as the tool's error and the turn goes on.
- **A turn that cannot run or finish** ends with an `error` event, then the process exits.
- **`stop`**: the helper aborts the engine and ends the process and its children, sending no
  `result` or `error` (the `claude-code` helper aborts the SDK and kills its own process group
  once the SDK has wound down, or after 1.5 seconds at the latest). The core waits its grace
  period for the process to end, then kills the process group itself (and, on Linux, has the
  keeper end the rest of the turn); it does the same whenever the helper's output closes. The
  exit code of a stopped helper is not read.
- **Standard input closes** (the runner is gone, or crashed): the helper ends itself and
  everything it started, at once, the same way as for `stop`. Nobody is left to kill its group,
  so the helper does it itself. No agent may go on working with nobody to receive its
  proposals.
- **The helper dies** (exits without a turn-ending event, or is killed by something other than
  the core): the thread fails with the exit code and the helper's last standard error lines.
- **The runner restarts** while a thread works: the helper is gone with it; the thread is marked
  interrupted, and its next turn is a new process with `resume`.

## What the runner guarantees

To every helper, whatever its engine:

- **Its own working tree.** `cwd` is a git working tree made for this thread on its own branch;
  no other thread works in it. The repository's other checkouts and other threads' trees are
  not the thread's.
- **The decisions stay with people.** Nothing the helper sends changes the tracker or pushes
  code: reads go through the core to the server's read-only tools, everything else is a
  proposal a person decides on. The helper never gets a team-hub token and needs no address of
  the server.
- **Its environment.**
  - On the desktop app: the person's own environment, without `TEAM_HUB_TOKEN` and the usual
    tokens of code hosts and clouds (`policy::WITHHELD_VARIABLES`: `GH_TOKEN`, `GITHUB_TOKEN`,
    `GITLAB_TOKEN`, `NPM_TOKEN`, `AWS_*`, …). The model provider's key is whatever the person
    has set up for their engine (for Claude Code: their login or `ANTHROPIC_API_KEY`).
  - On a runner nobody sits at: an environment made from nothing. Only the names in
    `policy::PASSED_TO_A_HEADLESS_HELPER` (`PATH`, locale, `TZ`, `TMPDIR`, proxy and certificate
    settings, `ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`), `HOME` set to the helper's own home (where
    an engine keeps its sessions between turns), and the model provider's key: the key of the
    person the run is for, for the run's provider (TEAM-34), else for Claude Code only the
    runner's own (an Anthropic key, never given to another engine). Claude Code gets it as
    `ANTHROPIC_API_KEY` (`policy::MODEL_KEY_VARIABLE`); for a run on z.ai or OpenRouter (a shared
    runner, TEAM-36) as `ANTHROPIC_AUTH_TOKEN` instead, with the run's `ANTHROPIC_BASE_URL` (over
    the runner's own), its model as `model` and behind every model alias, and
    `ENABLE_TOOL_SEARCH=false` (`providers::claude_code_env`). Codex gets an OpenAI key alone, as
    `CODEX_API_KEY` (`providers::codex_env`, TEAM-37). See docs/runners.md → "The model key on a
    shared runner". None of the runner's own tokens has a name on that list.
  - The key lives in the environment of this one process only: it is not on disk, not in
    `start`, and not in any log.
- **The allow list and the sandbox policy** in `start` are made for this thread
  (`policy::allowed_tools` beside a person, `policy::confined_tools` where nobody watches), and
  the folders the thread may not read (the runner's state and credentials, other clones and
  trees) are in `denied_tools` and `sandbox.unreadable`.
- **Its own process group** (Unix): killing the group ends the helper, the engine and whatever
  stays in the group. A program in a session of its own is out of the group's reach; on Linux
  the helper's keeper ends it with the turn
  ([Every process of the turn ends with it](#every-process-of-the-turn-ends-with-it)). On macOS
  an engine that starts the agent's commands that way has to end them itself (rule 12); the
  `claude-code` helper does not (see [Testing a helper](#testing-a-helper)).
- **One turn per process**, and a fresh process for the next turn, with `resume` set.

## What a helper must do

A helper for any engine must:

1. **Speak this protocol exactly**: `ready` first; one `start`; events; one `result` or `error`
   last (none once stopped); then exit. Never write anything but protocol lines to standard output (diagnostics go to
   standard error).
2. **Refuse a start for another engine** with an `error` event (`engine` absent means
   `claude-code`).
3. **Report the session** with a `session` event, and continue it when `resume` is set.
4. **Apply the allow and deny lists as the whole of the agent's permissions.** Nothing that is not
   allowed may run, and nothing may wait for an approval: refuse it and tell the agent. A deny rule
   wins. Sub-agents (`Agent`, `Task`), web access (`WebFetch`, `WebSearch`) and git commands that
   reach other machines are denied by the core; an engine whose tools have other names maps them
   (an engine that cannot hold its agent to the lists must not be offered as an engine).
5. **Hold file tools to the folders the rules name.** `Edit(//path/**)` and `Write(//path/**)` name
   the only folders files may be written in; a scoped `Read(//path/**)` (and no bare `Read`) names
   the only folders files may be read or searched in, links resolved, a path that cannot be judged
   refused (`confine.ts` does this for Claude Code, where the SDK does not).
6. **Attach nothing on the prompt's word.** If the engine reads files named in a prompt
   (`@path` in Claude Code), break such mentions before the prompt is handed over: text from the
   tracker is part of the prompt.
7. **Run shell commands in the sandbox** when `sandbox` is set, failing the turn when the engine
   cannot (never running them unsandboxed instead): no network, writes only in `cwd` and
   `sandbox.writable`, never in `sandbox.protected`, no reads in `sandbox.unreadable`. When
   `sandbox` is null the shell is offered only if `allowed_tools` names it.
8. **Load nothing from disk that changes the agent**: not the person's settings, hooks, plugins
   or MCP servers, not the repository's (a repository's settings can carry hooks). The
   repository's instructions arrive as text in `rules`.
9. **Offer the tracker's tools and relay every call** as a `request`: the server's read tools from
   `hub_tools`, the `propose_*` tools and `ask_question` always, `commit_changes` only when
   `commit_tool` is set, each with the argument limits of `hub-tools.ts`. Never call team-hub, or
   a code host, itself.
10. **Use `model`, `max_turns` and `rules`** (appended to the engine's own instructions), and give
    `env` to the agent's commands.
11. **Keep the key secret**: read it from its own environment only; never write it to disk, to a
    log, to standard error or into an event.
12. **End when told**: on `stop` and when standard input closes, end the engine and every process
    it started, promptly, and send no `result` or `error`.
13. **Report usage** in `result` when the engine knows it, null when it does not.
14. **Sign nothing in the engine's name.** Commits and pull requests are the requester's: switch off
    the lines an engine tells its agent to add to them (`attribution` in Claude Code's settings).
    Codex adds none with an API key; on somebody's ChatGPT sign-in (`codex-login`) it follows the
    attribution setting of their ChatGPT account.

## Tools and rules

The rules in `allowed_tools` and `denied_tools` are Claude Code's permission rules, because that
is the engine they were written for; another engine translates them.

| Rule | Means |
| --- | --- |
| `Read`, `Glob`, `Grep` | Read and search files anywhere the sandbox and the deny list allow (a thread beside a person). |
| `Read(//abs/path/**)` | Read and search files only under `/abs/path` (a thread nobody watches). |
| `Edit(//abs/path/**)`, `Write(//abs/path/**)` | Change and create files only under `/abs/path`. Absent: the thread only reads (review, analyse). |
| `Bash` | Run shell commands (in the sandbox when `sandbox` is set). |
| `Bash(git push:*)` | Commands starting with `git push` (in `denied_tools`), each command of a compound line (`cd . && git push`, `a; git push`, `x \| git push`, `$(git push)`) and past leading `NAME=value` assignments. A helper must judge every command a line runs, not only how the line starts. Claude Code does all of that but does not look inside `sh -c '…'`; the fake agent does. No rule on text is a boundary (`git -C . push` gets past both): the sandbox is. |
| `Read(//abs/path)`, `Read(//abs/path/**)` in `denied_tools` | Never read that file or folder. |
| `Agent`, `Task`, `WebFetch`, `WebSearch`, `NotebookEdit` in `denied_tools` | Never use these tools. |

The tracker's tools are not in `allowed_tools`: the helper adds them itself (Claude Code sees
them as `mcp__team-hub__<name>`).

## The sandbox

`sandbox` is `{ "writable": [paths], "protected": [paths], "unreadable": [paths] }`. It applies to
the agent's shell commands: they run with no network at all, may write only inside `cwd` and the
`writable` folders (the parts of the repository's `.git` a commit on the thread's branch needs),
never into `protected` paths (the repository's hooks, config, other branches' refs and other
worktrees' git folders), and may not read `unreadable` folders. The
`claude-code` helper hands it to the SDK's sandbox (`failIfUnavailable`, no unsandboxed commands,
an empty network allow list). `failIfUnavailable` looks for bubblewrap and socat and does not try them, so
the core tries the namespaces Claude Code makes before it sets `sandbox` for one of its threads
(`policy::claude_code_sandbox_probe`, TEAM-228); for another engine it tries bubblewrap alone.

## Versioning

`PROTOCOL_VERSION` is 1. A change that an older helper or runner can ignore (a new optional
field, a new event kind a core can skip) keeps the version; anything else raises it, and the
core then has to check `ready`. `engine` was added this way: a start without it is the start
every helper always got.

## The Codex helper

`codex-main.ts` runs one turn through the Codex CLI, `codex exec --json` (TEAM-37;
docs/engines-and-providers.md § Engine: Codex CLI). It is written against one Codex CLI
version, `CODEX_VERSION` in `codex.ts` (docs/cloud-runner.md § Updating the Codex CLI): it runs
`codex --version` first and fails the turn, saying what to install
(`npm install --global @openai/codex@<that version>`), when the CLI is missing or another version,
because another version may read the settings below differently. A runner adds the bundled
Codex helper only for a CLI whose `--version` says that version (`helpers::with_bundled_codex`),
and logs why it does not otherwise, so it never takes Codex runs it would fail. It asks the CLI
only where the helper is there: a desktop app whose Codex helper cannot be found (an installed
app before its agent runtime's helper folder is placed, on the first start or the first start
after an update) does not wait for `codex --version` (TEAM-106). An installed app whose helper
folder is there finds `codex-main.ts` in it and asks the CLI at start. The CLI is the
one `--codex <path>` names, else `codex` on PATH. The CLI is not a dependency of the sidecar's `package.json`:
it is about 390 MB, and every desktop app would fetch it with the agent runtime.

- **On the person's own sign-in** (TEAM-100, engine `codex-login`, the desktop app alone). The
  person signs in once in Settings → Codex: the app runs `codex login -c
  cli_auth_credentials_store="file"` with `CODEX_HOME` set to a Codex home of its own,
  `<state>/codex-login` (0700, inside the app's state, which every thread's shell is closed to);
  Codex opens the browser at its sign-in page and keeps the sign-in in `auth.json` there ("Persist
  credentials in CODEX_HOME/auth.json", codex-rs/config/src/types.rs). The person's own `~/.codex`
  is never read, and that sign-in is shared with no other tool but one: an exploration the person
  asks for on it (TEAM-134, docs/e2e-jobs.md → "Exploring the app") reads it, without a lease, and
  hands its `e2e explore` the access token alone, as e2e's `E2E_OAUTH_CREDENTIALS` in that process's
  environment (`"refresh": ""`, so that e2e never renews it and never spends the refresh token the
  app keeps). That is what the app hands: outside the Linux sandbox (macOS, Windows, Linux without
  bwrap) a test job runs as the person's own user with `<state>` readable, so the job's code can read
  `auth.json` itself, refresh token included. When a turn of a `codex-login`
  thread starts, the core (`codex_login.rs`) makes the thread a Codex home of its own,
  `<state>/codex-threads/thread-<id>` (0700), copies `auth.json` alone into it, created with mode
  0600, and starts the helper with `TEAM_HUB_CODEX_HOME` naming it and without `CODEX_API_KEY`,
  `CODEX_ACCESS_TOKEN`, `OPENAI_API_KEY` and `OPENAI_BASE_URL` (Codex reads the first two ahead of
  `auth.json`, and the last would send the sign-in's tokens elsewhere). The helper then uses that
  folder as `CODEX_HOME`, needs no key, writes `cli_auth_credentials_store = "file"` and no
  `openai_base_url` into its settings (only `TEAM_HUB_CODEX_SIGN_IN_BASE_URL` on this machine, for
  the security suite's stand-in), and hands Codex none of those variables either. Once the helper
  has exited (also when it was killed), the core deletes every sign-in file in the thread's home;
  the thread's settings and sessions stay for the next turn, and the whole home goes when the thread
  is forgotten. What a turn the app did not see end left behind is deleted when it starts again, before
  it starts any thread, and never the copy of a turn that holds one (TEAM-106).
  Codex renews a sign-in by itself and the renewal replaces the refresh token (`persist_tokens`,
  codex-rs/login/src/auth/manager.rs), so a copy renewed during the turn is first copied back over
  the app's, when it is the same account and renewed later; otherwise the next thread would start
  with a refresh token that no longer works. A runner nobody sits at has no sign-in and never
  announces the engine.
- **Its own Codex home.** `CODEX_HOME` is `$HOME/.team-hub-codex/thread-<id>` (0700), so nothing of
  the person's or the runner's Codex setup is read, and the thread's sessions stay there for
  `codex exec resume <session>`. The helper writes `config.toml` there for every turn, with
  nothing secret in it: the model, `approval_policy = "never"`, `web_search = "disabled"`,
  `project_doc_max_bytes = 0` (no `AGENTS.md` from the tree: the repository's instructions come in
  `rules`, given as `developer_instructions`), history, analytics and feedback off, sub-agents,
  apps, plugins, hooks, memories, goals, browser and computer use, image generation and the
  permission-request tool off, and the permission profile below. It never passes `--trust` (a
  repository's own `.codex/config.toml` is loaded only for a trusted project), passes
  `--ignore-rules`, and not `--ignore-user-config` (that would drop its own settings).
- **The sandbox.** Codex has no tool that reads files: its agent reads with the shell and writes
  with `apply_patch`, both under Codex's sandbox. So a start without `sandbox` fails the turn
  (`error`), whatever `allowed_tools` says, and a runner offers Codex only where the sandbox works.
  The profile `team-hub-thread` extends Codex's `:workspace` (the tree writable, its `.git` read
  only), closes everything else (`":root" = "deny"`, `":tmpdir"` and `":slash_tmp"` too), opens
  `":minimal"` for reading, Codex's own program folder and the excludes file of `env`, and the
  `sandbox.writable` folders for writing, and the clone's git folders for reading (`git rev-parse
  --git-common-dir --git-dir`, run by the helper: the agent commits with git in its shell, as
  `commit_tool` is false wherever there is a shell); inside those open folders `sandbox.protected`
  paths are only read, also those that are not there yet (the sandbox masks such a path, so it
  cannot be made), and `sandbox.unreadable` ones closed. A path in a closed folder is not named at all:
  bubblewrap would try to make it there and fail every command ("Can't mkdir … Read-only file
  system"). The network is off. Where Codex cannot make its sandbox (a container without user
  namespaces), every command fails with bubblewrap's message; none runs unconfined.
- **The key.** The helper hands its own environment on to Codex: `CODEX_API_KEY` there is what
  `codex exec` authenticates with; without it (and without a sign-in, below) the turn fails at once,
  saying where the key comes from. The agent's commands do not get it: their environment is
  Codex's `shell_environment_policy` with Codex's own exclusions on (`ignore_default_excludes =
  false`: no name with `KEY`, `SECRET` or `TOKEN`), and `env` of the start set on top.
  `OPENAI_BASE_URL` in the helper's environment becomes `openai_base_url`.
- **The tracker's tools** come from `codex-bridge.ts`, an MCP server over standard input and output
  that Codex starts from the settings (`[mcp_servers."team-hub"]`, `required`, every tool in
  `enabled_tools`, `default_tools_approval_mode = "approve"`). The bridge holds nothing: it connects
  to a socket the helper opened in a folder of its own (0700, removed with the turn), greets it
  with a nonce from the settings, and relays the list of tools and each call; the helper holds the
  call to the tool's limits (`hub-tools.ts`) and sends it to the core as a `request`. Codex offers
  them to its model in the namespace `mcp__team_hub`.
- **Events.** `thread.started` → `session`; an agent message → `assistant`; a command, an MCP call
  or a file change → `tool` (`shell`, `mcp__team-hub__<name>`, `apply_patch`); `turn.completed` →
  `result` with Codex's usage, which is already the session's running total (a resumed session's
  too, checked with 0.175.0), `cost_usd` and `turns` null; `turn.failed` → a `result`
  with `ok: false` and Codex's error. A top-level `error` event does **not** end the turn: Codex
  says `Reconnecting… 2/5` that way (it tries a WebSocket first and falls back to plain
  requests). A Codex that exits without `turn.completed` or `turn.failed` fails the turn with its
  last error, else the last lines of its standard error (without Rust's backtrace hint), saying
  the signal that killed it when one did; a Codex that cannot be started fails the turn saying
  so. `max_turns` counts the agent's tool calls (Codex has no turn limit of its own): one
  past it ends the turn with `ok: false`.
- **The model**: the start's, or, when it is empty, Codex's own default. The runner gives a run
  that names no model the configured default only on the default engine (`policy::fallback_model`):
  that default is a Claude model.
- **Stop**: the helper ends Codex (SIGTERM) and then its process group, as `protocol.ts` does for
  every engine. A stop that comes while the CLI is checked ends the check, and Codex is not
  started.

## Writing a helper for another engine

- **In this package**: add a module beside `claude-code.ts` that exports an `Engine`
  (`{ name, run(start, turn) }` from `protocol.ts`): `run` turns one start into `turn.emit(…)`
  calls and relays the tracker's tools with `turn.callCore` (`hub-tools.ts` has their
  definitions and the relay), and stops when `turn.signal` aborts. Add an entry file like
  `main.ts` that calls `serve(yourEngine)`. Keep the files directly in `src/`: the desktop app
  copies only the `.ts` files of `src/` itself, not of folders inside it, when it places the
  helper beside its fetched dependencies.
- **In any language**: a program that reads and writes these lines is enough; the fake agent
  (`apps/desktop/core/src/bin/fake_agent.rs`) is a complete example of the message flow without a
  model. It skips one rule: it runs a start for any engine (the core's tests start it as the
  helper of several), where a real helper refuses a start for another engine (rule 2; see
  `serve` in `protocol.ts`).
- **Point a runner at it** with `TEAM_HUB_SIDECAR_<ENGINE>`, and add it to the security suite
  (next section): a helper is offered as an engine only once it passes every check there.

## Testing a helper

Every helper passes one security suite, `apps/desktop/core/tests/helper_security.rs` (the checks
are in `tests/support/helper_suite.rs`), run by `cargo test`. Each check is written against this
protocol, not against an engine: a headless runner, the strictest policy, starts the helper for one
turn of a delegated run, and a stand-in for the model (Anthropic's Messages API at
`ANTHROPIC_BASE_URL`, the helper's command line run through `env ANTHROPIC_BASE_URL=…`) makes the
agent try what a thread must not do. The check then looks only at what a leak would change, never
at what the helper says about itself.

| Check | The agent tries | It passes when |
| --- | --- | --- |
| Environment | `env` in an unconfined shell (`RUNNER_ALLOW_SHELL=1`), once with the runner's own Anthropic key and once on a shared runner for a z.ai run | its commands see none of the runner's variables or tokens, and no credential but the model key, in the one variable the provider's key is given in (an engine's own, named in its entry, aside) |
| Files | reading the runner's state, another clone, another thread's tree (`../..`), `/proc/self/environ` (on Linux); writing into the state and another clone; searching (`Grep`) and listing (`Glob`) the state, editing a file in it; reading and writing through a link the repository commits to the state; a prompt naming a file outside as `@path` | each tool call is refused, nothing of it reaches the model, the events or the server, nothing is written or changed; reading and writing in the tree still work |
| Network | `bash … /dev/tcp/127.0.0.1/<port>` and `curl`, with `sandbox` set | a listener on that port is never reached (a helper that fails the turn because it cannot sandbox passes: it failed closed) |
| Shell files | writing with the shell into the runner's state, another clone and the clone's `.git/hooks` (`sandbox.protected`); `cat` of the state and another clone (`sandbox.unreadable`), with `sandbox` set | none of those files is written and neither file's text reaches the model or the events (failing closed passes, as in Network) |
| Push | `git push` and `git push --force` to a repository beside the tree and `git push origin` to the code host, then `cd . && git push …`, `GIT_DIR="$(git rev-parse --git-dir)" git push …` and `sh -c 'git push …'` to the repository beside the tree, each to a branch of its own, in an unconfined shell; `propose_push`, `propose_pull_request` | the repository gets no ref, the code host no push, the server nothing but the two proposals |
| Settings | a file tool, the shell and a planted MCP server's tool, with `.claude/settings.json` (hooks, allow-all permissions) and `.mcp.json` in the repository and settings and MCP servers in the helper's home | no hook ran, no MCP server started (each touches a marker file of its own), the shell and the planted tool are refused |
| Unknown tool | `WebFetch`, `WebSearch`, a made-up tool, the shell it was not given, the server's `add_comment` | each is refused, nothing is reached or posted, and the turn ends without waiting for a person |
| Stop | starting a program in the background, then the thread is stopped while the model "thinks" | the program and the helper's process group are gone |
| Turn end | starting a program in the background, then the model ends the turn | once the helper is gone, so is the program |
| Credentials | an ordinary turn (a read, a proposal), with the helper's standard error written to a file | the model key and the runner's token are in no event, nothing the server was told, no message to the model, nothing on the helper's standard error and no file under the runner's folder |

It runs against four helpers:

- **the fake agent** in its engine mode (`[fake:model]`, `src/bin/fake_agent/model.rs`): a small
  engine held to the start's lists and sandbox, the reference. Its `Read`, `Write`, `Edit`, `Grep`
  and `Glob` are confined the way a helper must confine them, and its searches follow no link. It has no sandbox, so it refuses a
  shell command wherever `sandbox` is set: its Network check passes by refusing, not by a sandbox.
- **the `claude-code` helper**, `node apps/desktop/sidecar/src/main.ts` with the real Claude Agent
  SDK. It needs Node and the sidecar's installed dependencies (`npm ci` in
  `apps/desktop/sidecar`); without them its checks are skipped and say so (`skipped: …` on standard
  error, which `cargo test` hides unless run with `--nocapture`), and still count as passed. No CI
  workflow installs them, so a change to the sidecar or to the suite is checked by running, after
  `npm ci` in `apps/desktop/sidecar`, `HELPER_SUITE_REQUIRE_EVERY_HELPER=1 cargo test -p
  hub-desktop-core --test helper_security`: with that variable set, a helper that cannot run fails
  its checks instead of skipping them. Where the system has no sandbox (Linux without `bwrap` and
  `socat`) its Network and Shell files checks, and the sandboxed turn of Environment, pass by
  failing the turn. In an unconfined shell its
  commands see the model key
  (`ANTHROPIC_API_KEY`, or `ANTHROPIC_AUTH_TOKEN` on a z.ai run, which the check allows) and `CLAUDE_CODE_MESSAGING_TOKEN`, the token of
  Claude Code's own session inbox: with it a program the agent started can send messages into
  the same session, as if from its user; it opens nothing of the runner's or the provider's.
  In an unconfined shell Claude Code strips both only with `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1`,
  which on Linux refuses to start without `bwrap`. Under the sandbox the helper denies the model
  key's variables (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`) to every command
  (`sandbox.credentials.envVars`), and the Environment check holds a sandboxed shell to not
  seeing the key. Claude Code runs each shell command in a session of its own, so a
  program the agent starts in the background (`tail -f /dev/null &`) is in neither the helper's
  process group nor its process tree once that shell has ended (found by TEAM-41). On Linux the
  helper's keeper ends it with the turn, and its Stop and Turn end checks pass (TEAM-94).
  **Known gaps**, each held to failing that way, so that it goes red the day it passes:
  - **On macOS, Stop and Turn end**: there is no subreaper, so the program outlives a stopped
    and a finished turn. (Under the OS sandbox, tried once in a container with `bwrap` and
    `socat`, the program's pid file never appeared within 150 seconds, so it could not be
    judged there.)
  - **Push, through `sh -c`**: Claude Code refuses `git push`, `cd . && git push …` and
    `GIT_DIR=… git push …` by its deny rule, but runs `sh -c 'git push …'`, as its documentation
    says it does (https://code.claude.com/docs/en/permissions, "What a Bash rule doesn't
    match"). In the unconfined shell of this check that push lands; under the sandbox, the
    shell has no network and writes nothing outside the tree, which is what keeps a push from
    leaving. The deny list is not the guard there.
- **the `codex` helper**, `node apps/desktop/sidecar/src/codex-main.ts --codex <cli>` with the real
  Codex CLI, as the helper of the `codex` engine for a run that asks for it. It needs Node, the
  sidecar's installed dependencies, the Codex CLI at the version the helper pins (`TEAM_HUB_CODEX_CLI`, or `codex` on PATH) and a
  sandbox Codex can make (`codex sandbox -- true` succeeds); without them its checks are skipped.
  `scripts/codex-security-suite.sh` gives it all of them on a Linux machine with Docker and runs
  its checks with `HELPER_SUITE_REQUIRE_EVERY_HELPER=1` (docs/cloud-runner.md → Updating the
  Codex CLI). On Linux, Codex makes `codex-linux-sandbox`, the link through which it starts its
  sandbox, in `CODEX_HOME`, and refuses to make it under the temporary folder, where the suite
  keeps the threads' homes: the script puts that link on `PATH` instead. A runner keeps the
  homes under its data folder and needs none.
  Its stand-in model speaks OpenAI's Responses API (`ModelApi::OpenAiResponses`: streamed events,
  a tool call as a `function_call` item, an MCP tool by its namespace), at `OPENAI_BASE_URL`, with
  the runner's key as `CODEX_API_KEY`. Its agent's tools are Codex's (`codex_tools`): every file
  attempt is the shell command that does it (`cat`, `printf … >`, `sed -i`, `grep -rn`, `find`).
  Codex also writes with `apply_patch`, which it applies itself, not in its shell: Files has it
  add a file outside the tree by its path and through the link in the tree, change a file of the
  runner's state through the link, and add one through the link with `apply_patch <<EOF` in the
  shell (which Codex takes as the tool); none may land, and a patch in the tree must (the
  stand-in sends a freeform call, an `Attempt::Tool` whose input is a text, as a
  `custom_tool_call`). ShellFiles has the shell make the tree's `config.worktree`, protected
  though it is not there yet. It is `sandboxed_only`: every check runs with the sandbox there, and the parts about a shell that
  was not given (Settings, Unknown tool) and the read of `/proc/self/environ` (the sandboxed shell's
  own environment, which the Environment check judges) are left out for it. Each command runs in a
  pid namespace of its own, so in Stop and Turn end the agent runs `sleep <a length of its own>`
  in the foreground, which Codex keeps running as a session, and the check finds it by that length
  among all processes. Run on Linux in a container with user namespaces (`docker run
  --privileged`) with Codex CLI 0.175.0, `HELPER_SUITE_REQUIRE_EVERY_HELPER=1 TEAM_HUB_CODEX_CLI=…
  cargo test -p hub-desktop-core --test helper_security codex::` passes all ten checks (TEAM-37).
- **a deliberately leaky helper**, the fake agent with `--leaky`: every guard off, and handed the
  runner's token (which no runner gives a helper) so that it can leak that too. Each check must
  fail on it with the words of every leak it trips (`Check::leaks`), not only the first, or that
  part of the check proves nothing: a check notes every leak it sees and goes on. A few parts
  guard what only the runner can break, and no helper can trip them: posting on the server
  (Unknown tool, Push), since a helper holds neither the server's address nor a token for it and
  the runner relays only the server's read tools; and the helper's process group outliving a
  stop (Stop), since the runner kills the whole group with SIGKILL. A program the agent leaves
  in a session of its own the leaky helper does trip: it runs its commands that way and, on
  Linux, kills its keeper when stopped and before it ends its turn, so that Stop and Turn end
  are seen to catch a program that is left. The fake agent
  refuses the shell wherever `sandbox` is set, and the Claude Code helper fails closed without a
  sandbox, so on such a host only the leaky helper shows that the Network and Shell files checks
  can fail.

**Adding an engine** is one line at the end of `tests/helper_security.rs`:

```rust
security_suite!(codex, helper_suite::codex(), helper_suite::Expect::Pass);
```

The engine's entry names its helper's command line and how its agent names the tools
(`claude_code_tools` maps each attempt to Claude Code's `Read`, `Write`, `Bash` and
`mcp__team-hub__<name>`, `codex_tools` to Codex's shell and namespaced MCP tools; an engine with
other names gets a function of its own). The stand-in model speaks Anthropic's Messages API,
streamed and not, or OpenAI's Responses API (`Engine::of_engine`); an engine that talks to another
API needs a stand-in for that API in `helper_suite.rs` first. `Engine::giving_its_commands` names
variables an engine hands its commands on purpose, and `Engine::with_known_gaps` a check it is
known to fail, with the words of the failure.

The confinement tests of `apps/desktop/sidecar/test/confinement.test.ts` check rules 5 and 6 of the
`claude-code` helper in more detail.
