# Agent engines × model providers: what we support (TEAM-32)

This is the research the rest of epic TEAM-31 builds on. A run in code is carried out by an
**engine** (the program that holds the agent loop) with a model from a **provider** (whose API
the model is reached through, and whose key pays). There are three engines and four providers,
so twelve pairs. Each pair gets a decision: **supported**, **later** (it works on paper and is
not needed now), or **not** (it cannot work, or the vendor rules it out).

How this was decided:

- Every claim about an engine or a provider is quoted from documentation fetched on
  **2026-12-09**, through Context7 (`npx ctx7 docs …`) or from the vendor's own page. Where a
  vendor's documentation site did not cover a point, the quote is from the vendor's source
  repository on GitHub (`openai/codex`, branch `main`, which was commit `5e9ddf4a6a1a` that
  day); such links are marked *source*. ctx7's one-line summaries above its snippets are not
  quoted, only the code or the page text.
- Nothing was run against a live endpoint. Where the documentation is silent, the pair says so
  and names the smoke test that has to settle it (in TEAM-36 or TEAM-37).
- Code references with line numbers were to `origin/main` at `68a5caa` when this was written, and
  have drifted since; the table of guarantees below and the "As built" notes name files and
  options without line numbers.

Out of scope, as the epic says: the server's own runs (refine, breakdown, triage, intake). They
call the providers' APIs directly through `modules/agents/src/providers/` (TEAM-7) and nothing
here changes them; see [Server runs](#server-runs-are-not-affected).

## The decision

| Engine ↓ / provider → | Anthropic | z.ai | OpenRouter | OpenAI |
| :- | :- | :- | :- | :- |
| **Claude Code** (Claude Agent SDK) | **supported** (today) | **supported** (standard API key; built in TEAM-36 on shared runners, live smoke test open) | **supported** (`anthropic/*` models routed to Anthropic; built in TEAM-36 on shared runners, live smoke test open) | **not** |
| **Codex CLI** (`codex exec`) | **not** | later | later | **supported** (personal key on a shared runner, engine `codex`; own sign-in on the desktop, engine `codex-login`, TEAM-100) |
| **Own API loop** (TEAM-38) | later (fallback) | later (fallback) | later (fallback) | later (fallback) |

In one line each:

- Every provider is covered by at least one engine: Anthropic, z.ai and OpenRouter by Claude
  Code, OpenAI by Codex. **No provider needs the own API loop**, so TEAM-38 can be closed once
  the smoke tests of TEAM-36 and TEAM-37 pass (see [TEAM-38](#team-38-close-it-once-the-smoke-tests-pass)).
- Pointing Claude Code at z.ai or OpenRouter is more than a new address: the key goes in a
  different variable, the model aliases need mapping, and tool search is best turned off.
- Codex speaks only the OpenAI Responses API, which rules out Anthropic and makes z.ai and
  OpenRouter possible but unneeded.
- Claude Code cannot reach OpenAI: it needs an Anthropic Messages endpoint, which OpenAI does
  not offer. OpenAI models through OpenRouter's Anthropic endpoint are a Claude Code ×
  OpenRouter case, and OpenRouter itself does not guarantee them.
- "Supported" rests on documentation and, for Codex, on TEAM-37's runs against the security
  suite, which settled two of the three points documentation did not cover: Codex's permission
  profile holds reads to the worktree, and where its sandbox cannot start every command fails
  with bubblewrap's message (see "As built (TEAM-37)" below). One point is still open: a z.ai
  standard key with tools on `/api/anthropic` (TEAM-36's live smoke test).

## What every engine has to match

Each engine has its own helper in `apps/desktop/sidecar` (`main.ts` → `claude-code.ts` for Claude
Code, `codex-main.ts` → `codex.ts` for Codex), picked per engine by `helpers::pick`. The runner
speaks JSON lines with each (`ToSidecar` / `FromSidecar` in `apps/desktop/core/src/protocol.rs`;
the contract is docs/sidecar-protocol.md, TEAM-35). What the Claude Code helper guarantees, and
where each guarantee lives (Codex's are in "As built (TEAM-37)" below):

| Guarantee | How the Claude Code helper does it today |
| :- | :- |
| Nothing is asked of a person | `permissionMode: 'dontAsk'` and a `canUseTool` that refuses (`sidecar/src/claude-code.ts`, `optionsFor`) |
| Only the allow list | `allowedTools` / `disallowedTools` from the runner (`claude-code.ts`, `optionsFor`; lists in `core/src/policy.rs`) |
| File tools stay in the worktree | `confine.ts` hooks: `Glob`/`Grep` follow `Read`'s folders, `@path` mentions are broken (`claude-code.ts`: `hooks: confinement(…)`, `withoutMentions`) |
| Shell: no network, writes only in the worktree | the SDK's OS sandbox, failing closed (`claude-code.ts`, `sandbox` with `failIfUnavailable: true`; `policy.rs` checks it exists and works) |
| No settings, hooks or MCP servers from disk | `settingSources: []`, `strictMcpConfig: true` (`claude-code.ts`, `optionsFor`) |
| Tracker access only through proposals | an in-process MCP server `team-hub` that relays to the core (`hub-tools.ts`, `mcpServers` in `claude-code.ts`) |
| No push or PR without a person | `Bash(git push:*)`, `gh`, … denied (`policy.rs`); `propose_push` / `propose_pull_request` decided in the app. Claude Code applies a deny rule to every command of a compound line (`cd . && git push`) and past a leading `GIT_DIR=…`, but not inside `sh -c '…'` (TEAM-94's Push check): in an unconfined shell that gets through, so there the sandbox (no network, no write outside the tree) is the real guard |
| Key only in one process's environment | on a headless runner the helper's environment is built from nothing plus the run's provider variables (`core/src/threads.rs`, `launch`; `core/src/providers.rs`, TEAM-36); the commands of an unconfined shell see the key in the one variable Claude Code reads it from (`ANTHROPIC_API_KEY`, or `ANTHROPIC_AUTH_TOKEN` for z.ai and OpenRouter), and Claude Code's own `CLAUDE_CODE_MESSAGING_TOKEN` (TEAM-41's Environment check, which runs a z.ai turn too) |
| A stopped or finished turn ends every process it started | the helper aborts the SDK and kills its process group, the runner kills the group too; on Linux the runner also starts the helper under a keeper, a child subreaper that kills every process below it when the turn ends (`core/src/process_tree.rs`, TEAM-94; a small program of its own that writes no core dump, TEAM-98), which reaches a program the agent starts in the background in a session of its own (Claude Code runs each command in one); **not met on macOS**, which has no subreaper (TEAM-41's Stop and Turn end checks stay known gaps there) |
| Sessions can be resumed | `resume` option, session id from the `init` message (`claude-code.ts`) |

A second engine is supported only when it meets every row. The security suite of TEAM-41
(`apps/desktop/core/tests/helper_security.rs`, docs/sidecar-protocol.md § Testing a helper) runs
the same checks against every helper: nothing asked of a person, only the allow list and tracker
access only through proposals (Unknown tool, Settings, Push), file tools in the worktree (Files),
no network in the shell and its writes only in the worktree (Network, Shell files), nothing from
disk (Settings), no push or PR without a person (Push), the key and the runner's tokens kept
(Environment, Credentials) and a stopped turn ending its processes (Stop). Resuming a session is
not a security check; `core/tests/engines.rs` covers it for a helper per engine.

## Engine: Claude Code (Claude Agent SDK)

**Headless invocation.** The helper calls `query()` of `@anthropic-ai/claude-agent-sdk`
(`main.ts:105`); the SDK runs Claude Code as a subprocess. Nothing changes per provider.

**Key and base URL.** Claude Code reads the endpoint and the credential from its environment,
and the helper passes the environment through the `env` option (`main.ts:72`):

> "`ANTHROPIC_API_KEY` | API key sent as `X-Api-Key` header." ·
> "`ANTHROPIC_AUTH_TOKEN` | Custom value for the `Authorization` header (the value you set here
> will be prefixed with `Bearer `)" ·
> "`ANTHROPIC_BASE_URL` | Override the API endpoint to route requests through a proxy or
> gateway." — [Claude Code: environment variables](https://code.claude.com/docs/en/env-vars)

> "**TypeScript**: `env` replaces the subprocess environment … In TypeScript, spread
> `process.env` into `env` to keep inherited variables" — [Agent SDK: configuration](https://code.claude.com/docs/en/agent-sdk/configuration)

What an endpoint must be for Claude Code to use it:

> "A gateway must expose at least one of the following API formats to Claude Code clients." —
> Anthropic Messages (`ANTHROPIC_BASE_URL`, `/v1/messages`), Amazon Bedrock InvokeModel, or
> Google Cloud's Agent Platform rawPredict. "**Anthropic Messages format**: the developer sets
> `ANTHROPIC_BASE_URL` to your gateway. Claude Code treats the gateway as the Claude API and
> can't tell which upstream you forward to." — [LLM gateway protocol](https://code.claude.com/docs/en/llm-gateway-protocol)

The model aliases Claude Code uses on its own (background work goes to the `haiku` alias) have
to point at the provider's model ids:

> "Each value must be a full model name, or the equivalent identifier for your API provider." ·
> "`ANTHROPIC_DEFAULT_HAIKU_MODEL` | The model to use for `haiku`, or background functionality" ·
> "`ANTHROPIC_DEFAULT_SONNET_MODEL` | The model to use for `sonnet` …" (likewise `_OPUS_` and
> `_FABLE_`) — [Claude Code: model configuration](https://code.claude.com/docs/en/model-config)

For a model id Claude Code does not recognize it assumes a context window; "set
`CLAUDE_CODE_MAX_CONTEXT_TOKENS` to the window size in tokens" corrects it (same page).

**Confinement.** All of it is client-side, in the SDK and the OS sandbox, so it is the same
for every provider. The sandbox options used today are documented as such:
`network.allowedDomains`, `strictAllowlist`, `filesystem.allowWrite` / `denyWrite` /
`denyRead`, and in TypeScript `failIfUnavailable` "defaults to `true`"
([Agent SDK TypeScript reference](https://code.claude.com/docs/en/agent-sdk/typescript),
[Python reference](https://code.claude.com/docs/en/agent-sdk/python)). The model calls are made
by the Claude Code process itself, outside the shell sandbox, so a blocked shell still reaches
the provider.

**The `propose_*` tools.** An in-process SDK MCP server (`createSdkMcpServer`, `hub-tools.ts:1`).
It is provider-independent, with one gateway caveat:

> "When `ANTHROPIC_BASE_URL` points to a gateway, Claude Code expects the gateway to forward
> `defer_loading` tool fields and `tool_reference` blocks … Tool search is on by default behind
> the gateway, so MCP tools are deferred" — [MCP: tool search through an LLM gateway](https://code.claude.com/docs/en/mcp)

> "On v2.1.305 or later, Claude Code resends a request without `defer_loading` fields and
> `tool_reference` blocks … after a `400` or `422` that names tool search" — [LLM gateway protocol](https://code.claude.com/docs/en/llm-gateway-protocol)

> "# Disable tool search entirely" / "`ENABLE_TOOL_SEARCH=false claude`" — [MCP](https://code.claude.com/docs/en/mcp)

A thread has a handful of hub tools, so deferring them buys nothing: set
`ENABLE_TOOL_SEARCH=false` for every provider other than Anthropic rather than rely on the
retry and on the bundled Claude Code version.

**Resume.** `resume: <session id>` ([Agent SDK TypeScript reference](https://code.claude.com/docs/en/agent-sdk/typescript),
"`resume` | `string` | Session ID to resume"). Transcripts are kept by Claude Code on the local
file system unless a `sessionStore` is given ([session storage](https://code.claude.com/docs/en/agent-sdk/session-storage)),
so resume works the same with every provider.

**Known limits.**

- Cost: "The `total_cost_usd` and `costUSD` fields are client-side estimates … computed locally
  from a price table bundled at build time, unless a `modelPricing` table is in effect. They can
  drift … when … the installed SDK version does not recognize a model" — [cost tracking](https://code.claude.com/docs/en/agent-sdk/cost-tracking).
  For GLM ids the bundled table has no price; for OpenRouter ids it is right only where Claude
  Code recognizes the id. So the `cost_usd` the helper reports (`main.ts:131`) is not to be
  trusted for these providers: pass a `modelPricing` table or price the tokens on the server.
- Desktop: the desktop app runs Claude Code on the person's own Claude sign-in and gets no key
  from the server (`modules/agents/src/lib.rs:217`, `runs.rs:908-916`). A non-Anthropic
  provider on the desktop needs a key from somewhere (see [open points](#open-points-for-the-owner)).

## Engine: Codex CLI

**Headless invocation.** `codex exec` with `--json`:

> "/// Action to perform. If omitted, runs a new non-interactive session." ·
> "/// Print events to stdout as JSONL." (`--json`) — *source* [codex-rs/exec/src/cli.rs](https://github.com/openai/codex/blob/main/codex-rs/exec/src/cli.rs) `:19`, `:95`

The JSONL events are `thread.started` (with `thread_id`), `turn.started`, `item.started`,
`item.updated`, `item.completed`, `turn.completed`, whose `usage` carries `input_tokens`,
`cached_input_tokens`, `cache_write_input_tokens`, `output_tokens`, `reasoning_output_tokens`,
and two failure events: `turn.failed` ("Indicates that a turn failed with an error", with an
`error`) and `error` ("Represents an unrecoverable error emitted directly by the event stream")
(*source* [codex-rs/exec/src/exec_events.rs](https://github.com/openai/codex/blob/main/codex-rs/exec/src/exec_events.rs) `:9-38`).
They map onto `AgentEvent` (`protocol.rs:87-113`): `thread.started` → `session`, agent
messages → `assistant`, command and MCP items → `tool`, `turn.completed` → `result` with tokens
and `cost_usd: None` (it is optional, `protocol.rs:105`), `turn.failed` → `result` with
`ok: false` and the error as its summary, and `error` → `error`. A turn ends on either
`turn.completed` or `turn.failed`, so the helper must not wait for `turn.completed` alone.

Flags that keep a run from picking up the person's own setup:

> "/// Do not load `$CODEX_HOME/config.toml`; auth still uses `CODEX_HOME`." (`--ignore-user-config`) ·
> "/// Do not load user or project execpolicy `.rules` files." (`--ignore-rules`) ·
> "/// Run without persisting session files to disk." (`--ephemeral`) — *source* `cli.rs:71-80`

Settings can be layered above every config file the user or the repository has, with
`-c key=value` (a `SessionFlags` layer) or with a config file the runner writes itself:

> precedence "3. `SessionFlags` (CLI overrides, applied as dotted-path TOML writes) 4. `Project`
> config (`.codex/config.toml`) … 6. `User` config (`config.toml`)" — *source*
> [codex-rs/config/src/loader/README.md](https://github.com/openai/codex/blob/main/codex-rs/config/src/loader/README.md) `:30`

At `5e9ddf4a6a1a` the `-c` flag is marked "/// Deprecated. Override a legacy configuration key.
/// Prefer a dedicated flag or set the key in `config.toml`." (*source*
[codex-rs/utils/cli/src/config_override.rs](https://github.com/openai/codex/blob/main/codex-rs/utils/cli/src/config_override.rs) `:21-25`).
So TEAM-37 writes the thread's settings into a `config.toml` it owns: in a per-thread
`CODEX_HOME` on a headless runner. On the desktop, where the person's own `CODEX_HOME` holds
their sign-in, `-c` (still accepted) or a dedicated flag is the way until Codex offers another;
TEAM-37 settles which.

A repository's own `.codex/config.toml` (which could bring hooks, MCP servers or exec policies)
is loaded only for a trusted project: "`To load {gated_features}, add {trust_key} as a trusted
project`", with `gated_features = "project-local config, hooks, and exec policies"` — *source*
[codex-rs/config/src/loader/mod.rs](https://github.com/openai/codex/blob/main/codex-rs/config/src/loader/mod.rs) `:1193`.
The runner must never pass `--trust` ("Save trust for this project and future chats, including
MCP commands outside the sandbox", `cli.rs:66`) nor write a trust entry.

**Key and base URL.** For OpenAI, from the environment, ahead of any stored login:

> "// API key via env var takes precedence over any other auth method." followed by
> `read_codex_api_key_from_env()` → `CodexAuth::from_api_key(…)` — *source*
> [codex-rs/login/src/auth/manager.rs](https://github.com/openai/codex/blob/main/codex-rs/login/src/auth/manager.rs) `:1659-1665`;
> and `codex exec` turns that branch on: `session_source:
> SessionSource::Exec, enable_codex_api_key_env: true, client_name: "codex_exec"` — *source*
> [codex-rs/exec/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/exec/src/lib.rs) `:877-879`.

So the variable for `codex exec` is `CODEX_API_KEY`. `OPENAI_API_KEY` is read by the
interactive sign-in screen to prefill the key (`tui/src/onboarding/auth.rs:1015`), not by this
path. The quoted path returns the key without a login flow and writes nothing; TEAM-41's "key
not on disk" test must confirm that for `codex exec`.

A ChatGPT sign-in is stored on disk: "/// Persist credentials in CODEX_HOME/auth.json." (the
default `file` mode), or in the OS keyring with `cli_auth_credentials_store = "keyring"` / `auto`
— *source* [codex-rs/config/src/types.rs](https://github.com/openai/codex/blob/main/codex-rs/config/src/types.rs) `:152-164`.
That setting lives in the person's `config.toml`, so `--ignore-user-config` drops it as well:
the user layer is then an empty table (*source* `config/src/loader/mod.rs:600-607`), the store
mode falls back to `cfg.cli_auth_credentials_store.unwrap_or_default()`, which is `File`
(*source* `core/src/config/mod.rs:4904-4909`, `config/defaults.toml:7`), and the auth config is
built from that mode (*source* `core/src/config/auth_keyring.rs:20-23`). Under
`--ignore-user-config` Codex therefore looks only for `CODEX_HOME/auth.json` and misses a
keyring sign-in, unless the mode is passed again: `-c cli_auth_credentials_store=<mode>` is
still accepted (*source* `utils/cli/src/legacy_fields.rs:11`). This was traced in the source,
not run.

The endpoint follows the auth mode. With an API key the built-in `openai` provider defaults to
`https://api.openai.com/v1`; with a ChatGPT sign-in to `CHATGPT_CODEX_BASE_URL`,
`https://chatgpt.com/backend-api/codex` (*source*
[codex-rs/model-provider-info/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/model-provider-info/src/lib.rs) `:88`, `:491-509`).
Both are replaced by the `openai_base_url` config key (*source* `core/src/config/mod.rs:4295-4301`),
so a thread's config leaves it unset, and the user config (dropped by `--ignore-user-config`)
and an untrusted project config cannot set it.

Another provider is a `[model_providers.<id>]` block with `base_url`, `env_key` and `wire_api`,
and only one wire is left:

> "`wire_api = "chat"` is no longer supported. How to fix: set `wire_api = "responses"` in
> your provider config." · "/// The Responses API exposed by OpenAI at `/v1/responses`." —
> *source* [codex-rs/model-provider-info/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/model-provider-info/src/lib.rs)

**Confinement.** Codex has no file-reading tool of its own. Its tool handlers
(`codex-rs/core/src/tools/handlers/`) define the shell (`exec_command`, `write_stdin`, *source*
[shell_spec.rs](https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/handlers/shell_spec.rs)),
`apply_patch` for edits, and `view_image`, which reads through the same sandbox context
(`view_image.rs:153-181`); there is no `read_file`, `list_dir` or `grep` handler. So the OS
sandbox is where reads, writes and network are held for every tool found there. That rests on
one listing of the handlers: TEAM-37 must list the tools a `codex exec` thread actually gets
(apps, plugins, code mode, image generation, sub-agents among the features in
`core/src/tools/spec_plan.rs`) and turn off what a thread must not have. Codex also has sub-agent tools (`multi_agents*.rs`, gated by
`collab_tools_enabled` in `core/src/tools/spec_plan.rs:923`); today's `Agent` / `Task` are
denied (`policy.rs:20-21`), so TEAM-37 turns them off and TEAM-41 checks it.

- Sandbox modes: `read-only`, `workspace-write` ("Same as `ReadOnly` but additionally grants
  write access to the current working directory"), `danger-full-access`; in `workspace-write`
  "/// When set to `true`, outbound network access is allowed. `false` by default." — *source*
  [codex-rs/protocol/src/protocol.rs](https://github.com/openai/codex/blob/main/codex-rs/protocol/src/protocol.rs).
  The same file keeps "`.codex`, `.git`, notably `.git/hooks`" read-only under a writable root,
  so a Codex thread commits through the app's `commit_changes` tool (`protocol.rs:62-64`), as a
  thread without a shell does today.
- Reads: `workspace-write` alone does not hold reads to the worktree ("The sandbox permits
  reading files, and editing files in `cwd` and `writable_roots`." — *source*
  [prompts/templates/permissions/sandbox_mode/workspace_write.md](https://github.com/openai/codex/blob/main/codex-rs/prompts/templates/permissions/sandbox_mode/workspace_write.md)).
  A permission profile is meant to: `[permissions.<name>]` with `workspace_roots`,
  `filesystem` (path → access mode, `deny` among them) and `network`, selected by
  `default_permissions` (*source* [config/src/permissions_toml.rs](https://github.com/openai/codex/blob/main/codex-rs/config/src/permissions_toml.rs));
  a fixture "/// Select the dev profile with `:minimal` read access" gives `":minimal"` read
  access (*source* `core/src/config/config_fixture.rs:74-84`), and the Linux sandbox README
  shows `[permissions.workspace.filesystem.":workspace_roots"] "**/*.env" = "none"`. What
  `:minimal` contains is not documented, and nothing fetched says how a profile and
  `sandbox_mode = "workspace-write"` combine. So the read limit rests on the profile, both
  points are unverified, and TEAM-41's "no reads outside the worktree" test settles them.
  TEAM-37 builds the profile: `:minimal` readable, the worktree writable, `~/.codex` and the
  folders of `policy.rs:44-59` denied, network off.
- Platforms: "On **macOS**, sandboxing works out of the box using the built-in Seatbelt
  framework." On Linux, bubblewrap — [Codex: sandboxing](https://learn.chatgpt.com/docs/sandboxing)
  ("Bubblewrap is the default filesystem sandbox." — *source*
  [codex-rs/linux-sandbox/README.md](https://github.com/openai/codex/blob/main/codex-rs/linux-sandbox/README.md)).
- When the sandbox cannot start: "Codex surfaces a startup warning when `bwrap` is missing or
  when the helper can't create the needed user namespace." ([sandboxing](https://learn.chatgpt.com/docs/sandboxing)).
  Neither page says whether commands then fail or run unconfined. Today's helper fails closed
  (`failIfUnavailable: true`, `main.ts:87`). So a runner offers Codex only where
  `policy::sandbox_probe()` says the sandbox works (`policy.rs:139`), and TEAM-41's
  "no network from the shell" test runs against Codex in a container without user namespaces.
- No sandbox, no Codex: a Claude Code thread on a system without a sandbox still works with
  file tools and no shell; a Codex thread would be unconfined. The desktop app on Windows, where
  `sandbox_state()` is always unavailable (`policy.rs:117-134`), does not offer Codex.
- Web: web search is on by default; "Set `web_search` to `"live"`, `"indexed"`,
  `"cached"`, or `"disabled"`" — *source* [codex-rs/features/src/lib.rs](https://github.com/openai/codex/blob/main/codex-rs/features/src/lib.rs).
  A thread runs with `web_search = "disabled"` (today `WebFetch` / `WebSearch` are denied,
  `policy.rs:22-23`).
- Approvals: `approval_policy = "never"`; under it "MCP tool call requires approval, but
  approval policy is never" denies any MCP tool not pre-approved — *source*
  [codex-rs/core/src/mcp_tool_call.rs](https://github.com/openai/codex/blob/main/codex-rs/core/src/mcp_tool_call.rs).

**The `propose_*` tools.** Codex takes MCP servers from config, stdio or streamable HTTP:
`[mcp_servers.<name>]` with `command`, `args`, `env`, `cwd` (stdio) or `url`, and
`enabled_tools` ("/// Explicit allow-list of tools exposed from this server.") — *source*
[codex-rs/config/src/mcp_types.rs](https://github.com/openai/codex/blob/main/codex-rs/config/src/mcp_types.rs).
Pre-approval is per server or per tool: `default_tools_approval_mode = "approve"` or
`[tools.<name>] approval_mode = "approve"` (same file, and `mcp_types_tests.rs`). So TEAM-37
needs a small stdio MCP server ("bridge") that the Codex helper starts through the config and
that relays each call to the helper, which sends it to the core as a `request` line as today.
MCP tool calls are not wrapped in the shell sandbox (`mcp_tool_call.rs` only forwards the
sandbox state to a server that asks for it): the bridge runs outside it and only relays, as
`hub-tools.ts` does.

**Resume.** `codex exec resume <id> [prompt]`: "/// Resume a previous session by id or pick the
most recent with --last." and "/// Conversation/session id (UUID) or thread name. UUIDs take
precedence if it parses." — *source* `cli.rs:206`, `:241`; the id is `thread.started`'s
`thread_id`. Sessions are rollout files under `$CODEX_HOME/sessions` (`SESSIONS_SUBDIR =
"sessions"`, *source* `codex-rs/rollout/src/lib.rs:88`, joined to `codex_home` in
`rollout/src/list.rs:361`), so a resumable thread is run without `--ephemeral` and with the
same `CODEX_HOME` each turn.

**Known limits.**

- Usage gives tokens, no price: `cost_usd` stays empty, and the server prices a `codex` run from
  the provider layer's OpenAI prices (`OPENAI_MODELS` in `modules/agents/src/providers/mod.rs`,
  TEAM-111): an estimate at base prices, with all input at the full rate, because
  `cached_input_tokens` is not passed on yet and no request's long-prompt rate is known.
- The ChatGPT sign-in lives in `CODEX_HOME` on the person's computer. That is the same standing
  as the Claude sign-in the desktop app already uses: team-hub never holds it and never sends
  it. What matters is that the thread's shell cannot read it, hence `~/.codex` in the deny list.
- `apply_patch` is offered only `if context.model_info.apply_patch_tool_type.is_some()`
  (*source* `core/src/tools/spec_plan.rs:1698`; the tool is "Well-suited for GPT-5 models",
  `apply_patch_spec.rs:7`): with OpenAI's models it is there; with other providers' models it may
  not be (relevant only to the *later* pairs).

**As built (TEAM-37, Codex CLI 0.175.0, docs/sidecar-protocol.md § The Codex helper).** Checked
by running `codex exec` against the security suite's stand-in for the Responses API, in a Linux
container with user namespaces:

- The key is `CODEX_API_KEY`, which the non-interactive docs name for `codex exec` ("To use a
  different API key for a single run, set `CODEX_API_KEY` inline", [Codex: non-interactive
  mode](https://learn.chatgpt.com/docs/non-interactive-mode)); the agent's commands do not see it
  (`shell_environment_policy` with Codex's default exclusions), it is sent only as the bearer of
  the requests, and no file of the turn holds it.
- The permission profile holds reads: with `":root" = "deny"` and `":minimal" = "read"` a command
  reads the tree and nothing of the runner's state, other clones or the `/tmp` the tests run in,
  and writes nowhere else. A deny rule for a path inside a closed folder must not be written
  (bubblewrap tries to make the path there and fails every command).
- `apply_patch` is applied by Codex itself through its sandboxed file system, not in the shell,
  and writes nothing outside the tree: a patch by an absolute path is refused, and one through a
  link in the tree to the runner's state fails ("Failed to create parent directories", "Failed to
  read file to update"), also when the agent says `apply_patch <<EOF` to the shell.
- A protected path that is not there yet, in a writable folder (`config.worktree` of the tree's
  git folder), is named `read` all the same: bubblewrap masks it, and the shell cannot make it.
- Where the sandbox cannot start (a container without user namespaces), each command fails with
  bubblewrap's message; nothing runs unconfined.
- A top-level `error` event is not the end of a turn (`Reconnecting… n/5`, while Codex falls back
  from a WebSocket to plain requests); only `turn.completed` and `turn.failed` are.
- MCP tools reach the model in a namespace, `mcp__team_hub` for the server `team-hub`.
- `turn.completed.usage` is the session's running total, also after `codex exec resume`.
- `codex exec resume <id>` continues the session: the next request carries the first turn's
  prompt. The agent commits with git in its shell once the clone's git folder is opened for
  reading (the core's writable parts of it for writing).
- Codex's own default model (0.175.0: `gpt-6.2-sol`) is used when the run names none. Since
  TEAM-111 the server names the organization's OpenAI default on a `codex` run a runner takes, so
  only `codex-login` runs still leave the model to Codex.

## Engine: own API loop (TEAM-38)

**Headless invocation, key and base URL.** Would be a helper written by us over the APIs the
server already speaks: Anthropic Messages, OpenAI Chat Completions and, for OpenAI itself, its
Responses API (TEAM-114), one entry per provider (`modules/agents/src/providers/mod.rs`). Any of
the four providers works on paper: z.ai and OpenRouter through their Chat Completions endpoints
(TEAM-10), OpenAI through Responses (on Chat Completions it refuses function tools for its
models), Anthropic through Messages.

**Confinement, tools, resume.** None of it exists. It would need its own file tools held to the
worktree (what `confine.ts` adds on top of the SDK, written again), its own shell under an OS
sandbox (what the SDK gets from `sandbox-exec` / bubblewrap), its own transcript store for
resume, and the hub tools as plain function tools. Every guarantee in the table above would be
code of ours instead of a vendor's, and TEAM-41 would test our sandbox, not theirs.

**Decision.** Later: not needed now, since every provider is covered by Claude Code or Codex.
It stays the fallback if a smoke test in TEAM-36 or TEAM-37 fails.

## The twelve pairs

Engine-level facts (invocation, confinement, `propose_*`, resume) are in the engine sections
above and hold for every provider; each pair lists what differs and its evidence.

### Claude Code × Anthropic: supported

- Invocation, confinement, tools, resume: as today ([Claude Code](#engine-claude-code-claude-agent-sdk)).
- Key: `ANTHROPIC_API_KEY` (`policy.rs:78`, set at `threads.rs:326` on a headless runner); the
  desktop app uses the person's own Claude sign-in. Base URL: Anthropic's default;
  `ANTHROPIC_BASE_URL` is passed from a headless runner's own environment (`policy.rs:89`).
- Models: `config.rs:11-12`.
- Limits: none new. It stays the default: no engine and no provider on a run means this pair
  (TEAM-31 criterion 3).

### Claude Code × z.ai: supported, with a standard API key

- Base URL `https://api.z.ai/api/anthropic`, key in `ANTHROPIC_AUTH_TOKEN`, model aliases
  mapped to GLM ids:

  > `"ANTHROPIC_AUTH_TOKEN": "your_zai_api_key"`, `"ANTHROPIC_BASE_URL": "https://api.z.ai/api/anthropic"`,
  > `"ANTHROPIC_DEFAULT_HAIKU_MODEL": "glm-5.3-flash[1m]"`, `"ANTHROPIC_DEFAULT_SONNET_MODEL": "glm-5.4[1m]"`,
  > `"ANTHROPIC_DEFAULT_OPUS_MODEL": "glm-5.4[1m]"`, `"API_TIMEOUT_MS": "3000000"` —
  > [z.ai: Claude Code](https://docs.z.ai/devpack/tool/claude)

  > "| Anthropic Message Protocol | `https://api.z.ai/api/anthropic` |" — [z.ai: GLM-5.3](https://docs.z.ai/guides/llm/glm-5.3)

- Which key: "Across supported endpoints, Standard keys use standard API billing, while Coding
  Plan keys use the corresponding plan. Changing the endpoint does not change the key's billing
  type." and, right after: "For example, using a Standard API Key in a coding tool does not
  consume your Coding Plan quota, even if you have a subscription. It may incur pay-as-you-go
  charges against your account balance." That rule is stated "For Standard and Coding Plan keys
  created from October 16 onward"; Standard keys are created "under Standard API Key" on the API
  Keys page — [z.ai: API key management](https://docs.z.ai/devpack/notice/api-key-management).
  So the docs indicate that a Standard key works at this address, billed to the account balance;
  the Claude Code page itself only tells plan subscribers where to create a key. Standard keys
  carry no usage restriction like the plan's. What stays undocumented is tool calls on this
  endpoint (below).
- Older keys are not covered by that rule. Keys created before October 16 on "An account that
  has ever purchased or had an active Coding Plan" are "Compatible" keys, which keep "existing
  usage and billing rules", and "Billing for an existing Compatible key depends on both the
  endpoint and whether the account has ever had a Coding Plan, regardless of which list the key
  appears in." The same page's table for Compatible keys lists `https://api.z.ai/api/anthropic`
  as the "Anthropic Messages — general endpoint", billed: "If the account has ever had a Coding
  Plan, calls use plan quota." (same page). So a Compatible key on this endpoint draws Coding
  Plan quota, which the plan terms below rule out for team-hub. A "standard API key" is not
  enough as the hint: it has to be a key the z.ai console labels Standard, created under
  Standard API Key, not one labelled Compatible.
- Coding Plan keys: the plan's terms say "If the system detects usage through unauthorized or
  unsupported tools (such as SDK-based access or other third-party integrations), some
  subscription benefits may be restricted" and "You shall not use the GLM Coding Plan quota for
  general-purpose API access … including but not limited to directly invoking model APIs from
  your own applications, bots, websites, SaaS products or other systems" —
  [z.ai subscription terms](https://docs.z.ai/legal-agreement/subscription-terms); "Account
  sharing or multi-user access is prohibited" — [usage policy](https://docs.z.ai/devpack/usage-policy).
  A team-hub run goes through the Agent SDK, possibly on a team's shared runner. Whether a
  person may use a plan key here is the owner's call (see [open points](#open-points-for-the-owner)); until then the
  settings hint asks for a key created under Standard API Key in the z.ai console, not one
  labelled Compatible (above).
- As built (TEAM-36): a shared runner gives the helper `ANTHROPIC_BASE_URL` (the `baseUrl` the
  server sends, else the address above), the key in `ANTHROPIC_AUTH_TOKEN`, an empty
  `ANTHROPIC_API_KEY`, all four `ANTHROPIC_DEFAULT_*_MODEL` and `CLAUDE_CODE_SUBAGENT_MODEL` set to
  the run's model (z.ai's newer setup maps every alias to one model too: "`ANTHROPIC_DEFAULT_HAIKU_MODEL`:
  `glm-5.4[1m]`, `…_SONNET_…`: `glm-5.4[1m]`, `…_OPUS_…`: `glm-5.4[1m]`" — [z.ai: switching models](https://docs.z.ai/devpack/latest-model)),
  and `ENABLE_TOOL_SEARCH=false`. A run without a model gets `glm-5.4` (the server's default for
  z.ai); a Claude id is refused before the helper starts. Not set: `API_TIMEOUT_MS` and the `[1m]`
  context (which needs `CLAUDE_CODE_AUTO_COMPACT_WINDOW`), Claude Code's defaults stay. docs/runners.md
  → "The model key on a shared runner" has the table.
- Tools: z.ai sets this endpoint up for Claude Code, which does nothing without tools, but no
  fetched page states that tool calls (or MCP tools) work on it. **Smoke test of TEAM-36**: a
  thread on z.ai, with a standard key, calls `propose_comment` and a `Read`. Run with
  `ENABLE_TOOL_SEARCH=false`.
- Limits: `cost_usd` from the SDK is an estimate that does not know GLM ids (see the engine
  section): price on the server with TEAM-10's GLM prices or pass `modelPricing`.

### Claude Code × OpenRouter: supported, for `anthropic/*` models routed to Anthropic

- Base URL `https://openrouter.ai/api`, key in `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_API_KEY`
  set to an empty string:

  > "Use the full OpenRouter Anthropic-compatible base URL, including the scheme:
  > `https://openrouter.ai/api` (**not** `https://openrouter.ai/api/v1` — Claude Code appends
  > `/v1/messages` …)" · "Provide your OpenRouter API key as `ANTHROPIC_AUTH_TOKEN`" ·
  > "**Important:** Explicitly blank out `ANTHROPIC_API_KEY` to prevent conflicts" —
  > [OpenRouter: Claude Code integration](https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration)

- Tools: "OpenRouter's "Anthropic Skin" behaves exactly like the Anthropic API. It handles
  model mapping and passes through advanced features like "Thinking" blocks and native tool
  use." (same page).
- Models: "Claude Code with OpenRouter is only guaranteed to work with the Anthropic first-party
  provider." and "Claude Code is optimized for Anthropic models and may not work correctly with
  other providers." (same page). "Provider" there is the upstream host, not the `anthropic/`
  model namespace: OpenRouter may serve an `anthropic/…` id from another host of the same model,
  and that is outside its guarantee. The page gives two ways to route to Anthropic, because
  "Claude Code sends standard Anthropic Messages API payloads without OpenRouter's `provider`
  object": "Create an OpenRouter Preset with `provider.order: ["anthropic"]` and reference it in
  your Claude Code model override (for example,
  `ANTHROPIC_DEFAULT_SONNET_MODEL="@preset/claude-code"`)", which keeps fallbacks to other
  hosts, or "Restrict to Anthropic only" in the account's provider settings, which "removes
  non-Anthropic backups for all requests in that account or workspace scope" (same page). A
  preset can also be added to a model id, `<model>@preset/<slug>`
  ([OpenRouter: presets](https://openrouter.ai/docs/guides/features/presets)).
- So the preset or the restriction lives in the person's OpenRouter account, but the run picks
  the preset through the `ANTHROPIC_DEFAULT_*_MODEL` values it already sets. This pair offers
  OpenRouter's `anthropic/…` model ids only (the provider layer's default is
  `anthropic/claude-sonnet-5.5`, `providers/mod.rs:266`), and TEAM-36 takes an optional preset
  slug with the person's OpenRouter key and sets every alias, and the thread's own model
  (`StartThread.model`, see TEAM-36 in the build order), to `<model>@preset/<slug>`. Without
  a preset or the account restriction the run still works on paper, but it is outside
  OpenRouter's guarantee, and the settings hint says so. Other OpenRouter models are *later*,
  after a smoke test each.
- As built (TEAM-36): as z.ai, at `https://openrouter.ai/api`, with every alias set to the run's
  `anthropic/…` model (default `anthropic/claude-sonnet-5.5`, the server's); any other model id,
  including a bare Claude id, is refused before the helper starts. The preset slug kept with the
  person's key is **not built**: it needs a field beside the personal key, on the server and the
  web's Settings → My keys, which the TEAM-36 brief left out. A person can name a preset in the
  run's model (`anthropic/claude-sonnet-5.5@preset/<slug>`), or restrict the OpenRouter account to
  Anthropic; without either the run works but is outside OpenRouter's guarantee.
- Limits: as z.ai for `cost_usd`; OpenRouter bills in its credits ("You are billed using your
  OpenRouter credits", same page).

### Claude Code × OpenAI: not

- Claude Code talks to an Anthropic Messages, Bedrock or Agent Platform endpoint only (quote in
  the engine section, [LLM gateway protocol](https://code.claude.com/docs/en/llm-gateway-protocol)).
  OpenAI's API is Chat Completions (the OpenAI entry of `PROVIDERS` in `modules/agents/src/providers/mod.rs`, its comment and address) and Responses (what Codex speaks, quoted in the engine section); no OpenAI page
  fetched for this offers an Anthropic Messages endpoint.
- The only road to an OpenAI model in Claude Code is OpenRouter's Anthropic Skin with an
  `openai/…` model id. That is paid with an OpenRouter key, so it is Claude Code × OpenRouter,
  and OpenRouter warns it is not guaranteed (above). A local translating proxy (LiteLLM and the
  like) would be one more process holding the key, outside every guarantee here: not pursued.
- OpenAI models are covered by Codex × OpenAI.

### Codex × Anthropic: not

- Codex sends only Responses-API requests (`wire_api = "responses"`, quoted above).
- Anthropic's OpenAI compatibility is Chat Completions at `https://api.anthropic.com/v1/`
  (`client.chat.completions.create`), and "This compatibility layer is primarily intended to
  test and compare model capabilities, and is not considered a long-term or production-ready
  solution for most use cases." — [Claude API: OpenAI SDK compatibility](https://platform.claude.com/docs/en/cli-sdks-libraries/libraries/openai-sdk).
  The API's own trace docs name that endpoint `POST /v1/chat/completions`
  ([OpenTelemetry spans](https://platform.claude.com/docs/en/api/opentelemetry/spans)).
- Anthropic models are covered by Claude Code × Anthropic.

### Codex × z.ai: later

- z.ai documents a Responses endpoint for Codex: "**Codex**: `https://api.z.ai/api/v1`"
  ([z.ai: switching models](https://docs.z.ai/devpack/latest-model)); "| OpenAI Response Protocol
  | `https://api.z.ai/api/v1` |" ([GLM-5.3](https://docs.z.ai/guides/llm/glm-5.3)). It would be
  `model_provider = "zai"` and `[model_providers.zai]` with `base_url = "https://api.z.ai/api/v1"`,
  `env_key = "ZAI_API_KEY"`, `wire_api = "responses"` in the thread's config.
- Later, because Claude Code × z.ai covers z.ai with less work, `apply_patch` depends on the
  model advertising it (engine section), and the Coding Plan terms apply in the same way. It
  becomes worth it only if the Claude Code smoke test with GLM fails.

### Codex × OpenRouter: later

- OpenRouter documents Codex: "`model_providers.openrouter.base_url` | OpenRouter API endpoint |
  `"https://openrouter.ai/api/v1"`", "`model_providers.openrouter.env_key` | Environment
  variable holding your API key", "`wire_api` | … `responses` is the only supported value",
  "`supports_websockets` | … Leave `false` for OpenRouter" —
  [OpenRouter: Codex desktop](https://openrouter.ai/docs/cookbook/coding-agents/codex-desktop);
  "`model_provider` and `model_providers` are only honored in the user-level
  `~/.codex/config.toml`." and "Codex ignores them in a project-scoped `.codex/config.toml`."
  (same page). So they go in a per-thread `CODEX_HOME/config.toml` (or as `-c` flags), never
  in the repository. Its Responses API takes tools
  ([OpenRouter: Responses API tool calling](https://openrouter.ai/docs/api_reference/responses/tool-calling)).
- Later, because Claude Code × OpenRouter already covers OpenRouter; this pair would add OpenAI
  models billed through OpenRouter, which nobody has asked for. OpenRouter notes non-OpenAI
  models need command-based auth for correct model metadata
  ([OpenRouter: Codex CLI](https://openrouter.ai/docs/cookbook/coding-agents/codex-cli)).

### Codex × OpenAI: supported

- Two ways, as the owner decided: the person's **OpenAI key** (shared runner only) and the
  person's **own Codex sign-in** (desktop only). The desktop gets no key from the server
  (`credentials` returns none for an interactive holder, `runs.rs:908-916`, and `model_key_of`
  only on a shared headless runner, `apps/desktop/core/src/app.rs:2438-2439`), so a desktop
  Codex thread uses the sign-in alone.
- Shared runner (key): `CODEX_API_KEY` in the helper's environment only, read before anything
  else (quote in the engine section); a fresh `CODEX_HOME` per thread under the helper's home
  (`threads.rs:323`), holding a `config.toml` without secrets and the sessions for resume.
- Desktop (sign-in): the person's own `CODEX_HOME`, with `--ignore-user-config` and
  `--ignore-rules` and the thread's settings layered on top (`-c` or a dedicated flag, see the
  engine section); the shell is denied `~/.codex`. `--ignore-user-config` also drops the
  person's `cli_auth_credentials_store` (engine section), so on its own it finds only an
  `auth.json` sign-in. For a keyring sign-in the helper reads that one key from the person's
  `config.toml` and passes it again (`-c cli_auth_credentials_store=<mode>`); TEAM-41 checks
  that a desktop thread signed in through the keyring authenticates.
- Base URL: with the key, `https://api.openai.com/v1`; with the sign-in,
  `https://chatgpt.com/backend-api/codex`. Both are Codex's defaults for the auth mode; the
  thread's config leaves `openai_base_url` unset, and neither the dropped user config nor an
  untrusted project config can set it (engine section).
- Confinement: `sandbox_mode = "workspace-write"` with network off, the permission profile of
  the engine section (it holds reads to the worktree: As built (TEAM-37)), `approval_policy = "never"`,
  `web_search = "disabled"`, no `--trust`.
- Tools: the stdio bridge as `[mcp_servers.team-hub]` with `enabled_tools` set to the thread's
  hub tools and `default_tools_approval_mode = "approve"`.
- Resume: `codex exec resume <thread_id>`.
- Limits: no price in the usage; Codex needs a working sandbox; `.git` read-only (commit through
  the app).

**As built (TEAM-100): the desktop on the person's own sign-in.** What was built differs from the
plan above in where the sign-in lives: not the person's own `CODEX_HOME` with
`--ignore-user-config`, but a Codex home of the app's own, which the person signs in to once
(Settings → Codex runs `codex login -c cli_auth_credentials_store="file"` there), and of which
each turn gets a copy of `auth.json` alone, in a Codex home of the thread's own (0700, the file
0600), wiped once the turn's helper has exited (docs/sidecar-protocol.md § The Codex helper). So the
person's own Codex settings, MCP servers, history and keyring are never read, and the keyring case
above does not arise: the app keeps its sign-in in the file. It is a separate engine, `codex-login`,
as recommended under "Codex sign-in on the desktop" below: the desktop announces it while signed in,
the server keeps it only from a person's desktop app and gives such a run only to its requester's
own (docs/agent-runs.md, "Engines"). The helper strips `CODEX_API_KEY` and `CODEX_ACCESS_TOKEN`
(read ahead of `auth.json`: "API key via env var takes precedence over any other auth method", then
the access token, in `load_auth`, codex-rs/login/src/auth/manager.rs), `OPENAI_API_KEY` and
`OPENAI_BASE_URL`, and sets no `openai_base_url`, so the sign-in goes to Codex's own address for it
alone. A sign-in that Codex renews during a turn is copied back first (the renewal replaces the
refresh token, `persist_tokens` there). Traced in the source on `main`, not run against a live
ChatGPT account: whether `codex exec` 0.175.0 renews the tokens in the file the same way, and two
threads that renew one sign-in at the same moment (each has the same refresh token; the second
renewal may be refused, and the person signs in again).

### Own API loop × Anthropic, × z.ai, × OpenRouter, × OpenAI: later (fallback)

- Each would work on paper over the server's provider wires (`providers/mod.rs:101-118`), with
  every confinement built by us ([engine section](#engine-own-api-loop-team-38)). Each provider
  already has a supported pair above, so none is needed now; each stays the fallback for its
  provider if that provider's smoke test fails.

## What the brief asked to settle

- **Does Claude Code (Agent SDK) work against z.ai's and OpenRouter's Anthropic-compatible
  endpoints with tools?** OpenRouter: documented, with tools, for Anthropic models served by
  Anthropic itself (a preset in the model ids, or the account restriction). z.ai:
  documented for Claude Code; tool calls are not stated explicitly and are the first smoke test.
  For both: the key goes in `ANTHROPIC_AUTH_TOKEN` (not `ANTHROPIC_API_KEY`), the
  `ANTHROPIC_DEFAULT_*_MODEL` aliases (haiku, sonnet, opus, fable) are mapped, and
  `ENABLE_TOOL_SEARCH=false`.
- **Codex CLI.** Headless: `codex exec --json`. Sandbox modes: `read-only`, `workspace-write`
  (network off by default), `danger-full-access`, plus permission profiles for read limits. MCP:
  stdio or HTTP servers from config, pre-approved per server or tool. Resume:
  `codex exec resume <id>`. Credentials: an OpenAI key from `CODEX_API_KEY` without a file, or a
  ChatGPT sign-in in `CODEX_HOME/auth.json` (or the keyring, which `--ignore-user-config` stops
  finding unless `cli_auth_credentials_store` is passed again).
- **OpenAI models through Claude Code?** Not with an OpenAI key. Only through OpenRouter's
  Anthropic Skin, which OpenRouter does not guarantee for non-Anthropic models.
- **Is a new address enough?** For Claude Code: address, key variable, model mapping and the
  tool-search switch, all environment variables of the helper process. For Codex: a provider
  block (address, key variable name, `responses` wire) in the thread's config.
- **Providers neither Claude Code nor Codex can serve** (input for the API helper): **none**.
- **Server runs**: not affected (next section).

### Server runs are not affected

The server's runs call providers through `modules/agents/src/providers/` (Anthropic Messages,
OpenAI's Responses API since TEAM-114, Chat Completions for OpenRouter and z.ai), with the
organization's key. No
engine runs there, and nothing in this table changes that code. The two meet only in names: the
provider ids the server already has (`AgentProvider`, `modules/agents/src/types.rs:71-79`) are
the ids TEAM-33 should use for a runner's run, with z.ai added by TEAM-10.

## Build order for TEAM-33..41

Cheapest first, and so that each step is usable on its own:

1. **TEAM-35** (done): the contract (docs/sidecar-protocol.md) and an optional `engine` on
   `StartThread`, with the helper picked per engine by `helpers::pick`
   (`TEAM_HUB_SIDECAR_<ENGINE>`). Engine ids: `claude-code` (absent means this) and `codex`;
   TEAM-100 added `codex-login`, Codex on the person's own sign-in in the desktop app.
2. **TEAM-33** (done): `engine` and `provider` on `NewRun` (`modules/agents/src/runs.rs:244-259`) and
   `AgentRun` (`types.rs:118-160`); engines in the `Heartbeat` (`runs.rs:674-692`), stored on
   `agent_runner` by the heartbeat upsert (`runs.rs:734-750`, with a migration) and read back
   where `claim` loads the runner row (`runs.rs:830-832`) and in `pinnable` (`runs.rs:759-765`);
   matching in `claim` (`runs.rs:855-866`) and in the by-name check `pinnable`
   (`runs.rs:758-789`). `AgentRun.provider` exists already and means "whom the server asked"
   (`types.rs:72-73`, `:138-139`): the server writes it when it runs a run itself
   (`worker.rs:288`), and `hold` clears it, with any model of another provider than Anthropic
   or any id with a `/`, when a runner claims the run (`runs.rs:1024-1036`), because a run that
   went back to the queue still carries the server's choice. Widening that column to "whose
   key pays" would lose a runner run's provider and model at the claim (an OpenRouter
   `anthropic/…` id has a slash), and `credentials` would then hand over the wrong key or none.
   So the runner's provider is a field of its own, set only from `NewRun`, which `hold` keeps;
   `hold` also keeps the model when it belongs to that provider, and clears only what the
   server chose. Absent fields mean Claude Code × Anthropic.
   Two more paths take a queued run without `claim` or `pinnable`, and need the same rule: an
   MCP client's `mine` (`modules/agents/src/runner_tools.rs:109-118`, which holds the run for
   `mcp-<user>`) with the queued-run filter of `list_my_runs` (`runner_tools.rs:151-159`), and
   the `runnerId` branch of run creation (`runs.rs:304-309`), which holds the run for the
   caller's own runner with no check. The latter checks the engines that runner stored. An MCP
   client announces no engine, so `mine` should take only a run with no engine and provider
   requested (and `list_my_runs` show the others as not takeable), unless the owner decides an
   MCP client may take any run.
   Runner side, so that a claimed run starts the engine and provider it asked for: `engine` and
   `provider` on the runner's copy of a run (`apps/desktop/core/src/runs.rs:143`), on
   `ThreadSeed` and the stored thread (`store.rs:185`, built at `app.rs:1988-1995`), so that a
   resumed turn keeps them; `StartThread.engine` (from TEAM-35) filled from the thread
   (`threads.rs:281-297`); and engines in `RunnerIdentity` (`api.rs:57-70`, built at
   `app.rs:1770-1796`) for both the desktop and the headless runner. Without them a Codex run
   starts the Claude Code helper (absent engine), and a runner that announces nothing matches
   only Claude Code.
   **As built:** as above. An MCP client announces no engine and takes only runs for Claude Code
   that asked for no provider; `list_my_runs` lists the others with `takeable: false`, and taking
   one answers with the reason (`modules/agents/src/runner_tools.rs`, docs/agent-runs.md →
   "Engines").
3. **TEAM-34** (done; docs/runners.md → "Shared runners"): one personal key per provider next to `anthropic_api_key`
   (`modules/agents/src/lib.rs:212-219`) instead of the one key name (`MODEL_KEY`,
   `runs.rs:695`); the "requester has a key" checks per provider (`runs.rs:773`, `:861`, and on
   the web launch form `modules/agents/web/runs.tsx:1181-1183`, which looks for
   `anthropic_api_key` by name); the Anthropic-only messages at `runs.rs:774` and in the runner,
   `apps/desktop/core/src/app.rs:2445`; `credentials` hands over only the run's provider key
   (`runs.rs:914-926`); the runner keeps it per run (`apps/desktop/core/src/runs.rs:225-228`,
   `app.rs:2438-2448`) and sets the variable the engine and provider need instead of the fixed
   `ANTHROPIC_API_KEY` (`policy.rs:78`, `threads.rs:324-327`, `headless.rs:21`, `:30`, `:196`).
   As built, that last part moved on: TEAM-36 and TEAM-37 set the provider's own variables
   (`providers::claude_code_env`, `providers::codex_env`), and a shared runner announces Claude
   Code with Anthropic, Z.AI and OpenRouter and, with the Codex helper, Codex with OpenAI.
4. **TEAM-36** (Claude Code × z.ai, × OpenRouter): in `threads.rs:316-328` and through
   `StartThread.env` (`protocol.rs:66`, merged at `main.ts:72`) set `ANTHROPIC_BASE_URL`,
   `ANTHROPIC_AUTH_TOKEN`, an empty `ANTHROPIC_API_KEY`, all four `ANTHROPIC_DEFAULT_*_MODEL`
   variables (z.ai's own setup maps three; an unmapped `fable` would reach z.ai as a Claude id) and `ENABLE_TOOL_SEARCH=false` per run; for such a run the runner's own
   `ANTHROPIC_BASE_URL` (`policy.rs:89`) must not win. For OpenRouter, an optional preset slug
   of the person's, added to every alias as `<model>@preset/<slug>` (see the pair). Models per
   provider instead of the fixed
   Claude list (`core/src/config.rs:11-12`, `commands.rs:271`). The thread's main model is
   passed to Claude Code as written (`model: start.model`, `main.ts:68`), and the
   `ANTHROPIC_DEFAULT_*_MODEL` variables only change what the aliases resolve to, so a full id
   such as `claude-opus-5-5` would reach z.ai or OpenRouter unmapped, and on OpenRouter skip the
   preset. For a non-Anthropic provider `StartThread.model` must therefore be that provider's
   model id (on OpenRouter with the `@preset/<slug>` suffix) or an alias such as `sonnet`. That
   includes the runner's fallback when a run names no model, today the Claude default
   (`app.rs:1995`, `DEFAULT_MODEL` at `config.rs:11`): it picks a model per provider. Cost: `modelPricing` or server
   prices (`main.ts:123-135`). Smoke tests first: tools on z.ai, `propose_*` on both.
   **As built:** a shared runner announces `claude-code` with `anthropic`, `zai` and `openrouter`
   and sets the variables on the helper's process environment in `launch` (`core/src/threads.rs`,
   `core/src/providers.rs`), not through `StartThread.env`, so that no key is in the start message;
   the sidecar only denies the key's variables to sandboxed commands (`sandbox.credentials.envVars`).
   The run's model and the no-model fallback are per provider (`providers::default_model`,
   `provider_model`), and a gateway run's `StartThread.model` is that provider model, not the
   run's model as written: an alias, `best`, `default` and `opusplan` included, becomes the default. Not built: the OpenRouter preset slug (see the
   pair), the desktop `models` list per provider (for Claude Code the desktop app runs Anthropic only, below), and
   cost (the SDK's estimate is still reported; the server does not price runner runs). The smoke
   tests need live keys and are still open.
5. **TEAM-41** (done): one suite every helper passes (`apps/desktop/core/tests/helper_security.rs`,
   `support/helper_suite.rs`), run against the fake agent, the Claude Code helper and the Codex
   helper, with checks that the key is not on disk; the Codex checks are skipped where its
   sandbox cannot start. TEAM-100 added a sign-in check for the `codex-login` helper (the sign-in
   reaches neither the model nor any file outside the app's own copy). There is no keyring case:
   the desktop keeps Codex's sign-in on the file (open point 3).
6. **TEAM-37** (done; Codex × OpenAI on a key; the desktop sign-in is TEAM-100's, open point 3): a second helper next to the Agent SDK one, `codex exec --json`
   per turn, ending a turn on `turn.completed` or `turn.failed`; the stdio bridge for hub tools;
   the permission profile; `.codex` added to
   `PRIVATE_IN_HOME` (`policy.rs:44-59`); offered only when `sandbox_probe()` passes
   (`policy.rs:139`). Desktop sign-in and shared-runner key as in the pair above.
7. **TEAM-39**: the picker and defaults, once there is more than one engine and provider to
   pick; web launch form `modules/agents/web/runs.tsx:1172-1183`, desktop `models` command
   (`commands.rs:271`).
   **As built:** the web's dialog for a run in code picks the engine, the provider and a model the
   engine can use with it, from the pairs a runner that would be offered the run announces and the
   keys the person stored (Claude Code with Anthropic always, for the queue); it starts from the
   person's default, else the project's, else Claude Code with Anthropic and the organization's
   default model (`modules/agents/src/run_defaults.rs`, docs/agent-runs.md → "Defaults for runs in
   code"). Defaults only fill the picker; the server applies none to a run. The Runners page shows
   each runner's engines, and the desktop app shows a thread's engine and provider, read only. Not
   built: a picker in the desktop app (for Claude Code it announces Anthropic alone, see open point
   2) and for `custom` runs, which the server carries out and which name no engine from the web.
   A run left at the runner's default model names none, so the runner chooses it (for Codex, the
   engine's own); the picker shows the pair's default only as the model the run likely gets.
8. **TEAM-40** (done): the cloud runner image installs the Codex CLI the helper pins next to the
   sidecar, keeps bubblewrap, and `RUNNER_ENGINES` narrows the engines it announces. Without
   it the runner announces every engine it can run: Claude Code, and Codex on a shared runner
   where the sandbox works (docs/cloud-runner.md → Engines).
9. **TEAM-38**: close (next section).

## TEAM-38: close it once the smoke tests pass

Every provider has a supported pair without an own loop: Anthropic, z.ai and OpenRouter through
Claude Code, OpenAI through Codex. An own loop would rebuild every guarantee that Claude Code
and Codex give us for free, and add our own sandbox to test. **Recommendation: close TEAM-38 as
not needed**, conditional on two smoke tests: a Claude Code thread on z.ai, with a standard
API key, that calls tools (TEAM-36), and a Codex thread on OpenAI that calls `propose_*` through the bridge (TEAM-37). If
either fails and the other engine cannot take that provider, TEAM-38 reopens for that provider
alone. "Every provider covered" is not "every model covered": OpenRouter's non-Anthropic models
stay *later* either way.

## Open points for the owner

These were not settled by the brief or the tickets; this research recommends, the owner decides.

1. **z.ai Coding Plan keys.** The plan's terms rule out "SDK-based access" and "your own
   applications … or other systems", and multi-user access. A key labelled Compatible (created
   before October 16 on an account that ever had a Coding Plan) also draws plan quota at
   `/api/anthropic` (see the pair). Recommendation: offer z.ai only with a key the z.ai console
   labels Standard, created under Standard API Key (not Compatible, not Coding Plan), and say so
   in the key's hint.
2. **Keys for z.ai and OpenRouter on the desktop.** The desktop app gets no key from the server
   (`runs.rs:908-916`) and runs Claude Code on the person's Claude sign-in. Either the server
   hands the person's own provider key to their own interactive runner for that run (a change of
   the rule "keys leave the server only for a runner nobody sits at"), or the desktop app keeps
   the key in the OS keychain as it keeps its API token (`apps/desktop/core/src/secrets.rs:1-2`).
   TEAM-34 picks one. **As built by TEAM-34:** the rule stays: keys leave the server only for a
   shared runner, never for the desktop app (`credentials` returns none for an interactive
   holder). That leaves the OS keychain as the recommendation for a desktop thread on Z.AI or
   OpenRouter; the owner decides it with TEAM-36. **As built by TEAM-36:** still open. The desktop
   app (and a runner of somebody's own) announces Claude Code by id alone, which the server reads
   as Anthropic, and a z.ai or OpenRouter run that reaches it fails before the helper starts:
   pointing Claude Code at another address with the person's own Claude sign-in would hand that
   address their Claude credentials. (Beside it the desktop app announces each other engine it has
   a helper for by id alone, and `codex-login` while the person is signed in to Codex, TEAM-100.)
3. **Codex sign-in on the desktop and "the key never on disk".** The sign-in is the person's own
   file (or keyring entry), written by Codex, never by team-hub; the same as the Claude sign-in
   the desktop app uses today. A keyring entry is found under `--ignore-user-config` only if the
   helper passes the person's `cli_auth_credentials_store` again (see the pair). Recommendation:
   accept it, deny the thread's shell `~/.codex`, and
   have the desktop announce "Codex (sign-in)" and a shared runner "Codex (key)", as separate
   engines; the desktop never takes shared runs.
   **As built by TEAM-100:** separate engines, `codex` (a key) and `codex-login` (the person's
   sign-in, announced only by their own desktop app while they are signed in, and given only to
   the requester's own desktop app). The person signs in with `codex login` into a Codex home the
   app owns, kept on the file (`cli_auth_credentials_store="file"`), never their own `~/.codex`;
   each turn gets a copy of `auth.json` alone in a Codex home of the thread's, wiped when the turn
   ends (`apps/desktop/core/src/codex_login.rs`, docs/sidecar-protocol.md → "The Codex helper").

## Sources (fetched 2026-12-09)

- Claude Code / Agent SDK: [env vars](https://code.claude.com/docs/en/env-vars),
  [model configuration](https://code.claude.com/docs/en/model-config),
  [LLM gateway protocol](https://code.claude.com/docs/en/llm-gateway-protocol),
  [LLM gateway: connect](https://code.claude.com/docs/en/llm-gateway-connect),
  [MCP](https://code.claude.com/docs/en/mcp),
  [Agent SDK configuration](https://code.claude.com/docs/en/agent-sdk/configuration),
  [Agent SDK TypeScript](https://code.claude.com/docs/en/agent-sdk/typescript),
  [sessions](https://code.claude.com/docs/en/agent-sdk/sessions),
  [session storage](https://code.claude.com/docs/en/agent-sdk/session-storage),
  [cost tracking](https://code.claude.com/docs/en/agent-sdk/cost-tracking),
  [hosting](https://code.claude.com/docs/en/agent-sdk/hosting).
- Claude API: [OpenAI SDK compatibility](https://platform.claude.com/docs/en/cli-sdks-libraries/libraries/openai-sdk),
  [OpenTelemetry spans](https://platform.claude.com/docs/en/api/opentelemetry/spans).
- z.ai: [Claude Code](https://docs.z.ai/devpack/tool/claude),
  [quick start](https://docs.z.ai/devpack/quick-start),
  [switching models](https://docs.z.ai/devpack/latest-model),
  [GLM-5.3](https://docs.z.ai/guides/llm/glm-5.3),
  [API key management](https://docs.z.ai/devpack/notice/api-key-management),
  [FAQ](https://docs.z.ai/devpack/faq), [usage policy](https://docs.z.ai/devpack/usage-policy),
  [subscription terms](https://docs.z.ai/legal-agreement/subscription-terms).
- OpenRouter: [Claude Code integration](https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration),
  [Codex CLI](https://openrouter.ai/docs/cookbook/coding-agents/codex-cli),
  [Codex desktop](https://openrouter.ai/docs/cookbook/coding-agents/codex-desktop),
  [Responses API tool calling](https://openrouter.ai/docs/api_reference/responses/tool-calling).
- Fetched again for TEAM-36 on 2026-12-10 (Context7): Claude Code
  [env vars](https://code.claude.com/docs/en/env-vars) (`ANTHROPIC_DEFAULT_FABLE_MODEL`,
  `CLAUDE_CODE_SUBAGENT_MODEL`, `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB`),
  [authentication](https://code.claude.com/docs/en/authentication) (`ANTHROPIC_AUTH_TOKEN` is sent as
  `Authorization: Bearer` and wins over `ANTHROPIC_API_KEY`), z.ai
  [switching models](https://docs.z.ai/devpack/latest-model) (every alias on `glm-5.4[1m]`), OpenRouter
  [Claude Code integration](https://openrouter.ai/docs/cookbook/coding-agents/claude-code-integration)
  (unchanged: `https://openrouter.ai/api`, token in `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_API_KEY=""`).
- Codex: [sandboxing](https://learn.chatgpt.com/docs/sandboxing) (formerly
  developers.openai.com/codex/concepts/sandboxing); source files in
  [openai/codex](https://github.com/openai/codex) on `main`: `codex-rs/exec/src/cli.rs`,
  `exec/src/exec_events.rs`, `utils/cli/src/config_override.rs`, `config/src/loader/README.md`,
  `config/src/loader/mod.rs`, `config/src/types.rs`, `config/src/mcp_types.rs`,
  `config/src/permissions_toml.rs`, `core/src/mcp_tool_call.rs`,
  `core/src/tools/spec_plan.rs`, `core/src/tools/handlers/shell_spec.rs`,
  `core/src/tools/handlers/apply_patch_spec.rs`, `core/src/tools/handlers/view_image.rs`,
  `protocol/src/protocol.rs`, `model-provider-info/src/lib.rs`, `login/src/auth/manager.rs`,
  `rollout/src/lib.rs`, `linux-sandbox/README.md`, `features/src/lib.rs`, `exec/src/lib.rs`,
  `core/src/config/config_fixture.rs`. Line numbers are at
  commit `5e9ddf4a6a1a`.
