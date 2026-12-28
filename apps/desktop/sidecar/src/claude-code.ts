/**
 * The `claude-code` engine: one turn of a thread through the Claude Agent SDK.
 *
 * Everything here is specific to the SDK: the options it is given (permissions, sandbox,
 * settings it must not load), the tracker's tools as an in-process MCP server, the hook of
 * `confine.ts`, and how the SDK's messages become the protocol's events. The protocol loop
 * and the bridge to the core are engine-neutral (`protocol.ts`, `hub-tools.ts`); another
 * engine is a module like this one beside it (docs/sidecar-protocol.md § Writing a helper).
 */
import { createSdkMcpServer, type Options, query, type SDKAPIRetryMessage, tool } from '@anthropic-ai/claude-agent-sdk';

import type { HubTool } from '../../ui/src/bindings/HubTool.ts';
import { confinement, withoutMentions } from './confine.ts';
import { COMMIT_TOOL, HUB_INSTRUCTIONS, HUB_SERVER, hubTools, PROPOSE_TOOLS, relay } from './hub-tools.ts';
import type { CallCore, Engine, Start, Turn } from './protocol.ts';

const DETAIL_LENGTH = 400;

/**
 * Where a model key reaches the helper: `ANTHROPIC_API_KEY` for Anthropic, `ANTHROPIC_AUTH_TOKEN`
 * for a gateway (`providers.rs`). Claude Code needs it for its own calls; a sandboxed command does
 * not, so Claude Code unsets both before each one (https://code.claude.com/docs/en/sandboxing,
 * "Protect credentials"). An unconfined shell is not covered: docs/runners.md, "What the agent's
 * commands see".
 */
const MODEL_KEY_VARIABLES = ['ANTHROPIC_API_KEY', 'ANTHROPIC_AUTH_TOKEN'];

/** The names to put on the allow list, as the agent sees them: `mcp__team-hub__<name>`. */
export const hubToolNames = (readTools: HubTool[], commitTool = false) =>
  [...readTools.map((known) => known.name), ...PROPOSE_TOOLS.map((known) => known.name), ...(commitTool ? [COMMIT_TOOL.name] : [])].map((name) => `mcp__${HUB_SERVER}__${name}`);

/**
 * One server with the read-only tools of team-hub and the tools to propose and ask. Every
 * call is relayed to the core, which holds the token and decides what a thread may do; this
 * process never talks to team-hub itself.
 */
export const hubServer = (readTools: HubTool[], callCore: CallCore, commitTool = false) =>
  createSdkMcpServer({
    name: HUB_SERVER,
    version: '0.1.0',
    instructions: HUB_INSTRUCTIONS,
    tools: hubTools(readTools, commitTool).map((known) => {
      const call = relay(callCore, known.request);
      const handler = async (input: unknown) => {
        const { text, isError } = await call(input);

        return isError ? { content: [{ type: 'text' as const, text }], isError: true } : { content: [{ type: 'text' as const, text }] };
      };

      return known.readOnly ? tool(known.name, known.description, known.shape, handler, { annotations: { readOnlyHint: true } }) : tool(known.name, known.description, known.shape, handler);
    }),
    alwaysLoad: true,
  });

/**
 * The built-in tools named on the allow list: `Edit(//path/**)` names `Edit`. A `Read` rule
 * covers the tools that search files too, so they are offered wherever reading is.
 */
const builtInTools = (allowed: string[]) => {
  const named = allowed.map((rule) => rule.split('(')[0]).filter((name) => !name.startsWith('mcp__'));

  return [...new Set(named.flatMap((name) => (name === 'Read' ? ['Read', 'Glob', 'Grep'] : [name])))];
};

const notConnected: CallCore = async () => {
  throw new Error('This turn is not connected to the core.');
};

/** The SDK's options for a turn. Without a turn (the tests): no core to relay to, never aborted. */
export const optionsFor = (start: Start, turn: Pick<Turn, 'callCore' | 'signal'> = { callCore: notConnected, signal: new AbortController().signal }): Options => {
  const abortController = new AbortController();

  turn.signal.addEventListener('abort', () => abortController.abort(), { once: true });

  return {
    cwd: start.cwd,
    model: start.model,
    abortController,
    maxTurns: start.max_turns,
    ...(start.resume ? { resume: start.resume } : {}),
    env: { ...process.env, ...start.env, CLAUDE_AGENT_SDK_CLIENT_APP: 'team-hub-desktop/0.1.0' },
    // Nobody is there to approve anything: what is not on the allow list is refused.
    permissionMode: 'dontAsk',
    tools: builtInTools(start.allowed_tools),
    allowedTools: [...start.allowed_tools, ...hubToolNames(start.hub_tools, start.commit_tool)],
    disallowedTools: start.denied_tools,
    hooks: confinement(start.cwd, start.allowed_tools),
    canUseTool: async (toolName) => ({
      behavior: 'deny',
      message: `${toolName} is not on this thread's allow list. Nobody can approve it here; do the task without it, or say what you would need.`,
    }),
    ...(start.sandbox
      ? {
          sandbox: {
            enabled: true,
            failIfUnavailable: true,
            allowUnsandboxedCommands: false,
            autoAllowBashIfSandboxed: true,
            network: { allowedDomains: [], strictAllowlist: true, allowLocalBinding: false },
            filesystem: { allowWrite: start.sandbox.writable, denyWrite: start.sandbox.protected, denyRead: start.sandbox.unreadable },
            credentials: { envVars: MODEL_KEY_VARIABLES.map((name) => ({ name, mode: 'deny' as const })) },
          },
        }
      : {}),
    systemPrompt: { type: 'preset', preset: 'claude_code', append: start.rules },
    // The person's own Claude Code settings bring their hooks, plugins and MCP servers, and a
    // repository's settings can bring hooks of its own; a thread gets none of them.
    settingSources: [],
    // Commits and pull requests are the requester's (docs/runners.md): without this Claude Code
    // tells its agent to end each with a line naming Claude (TEAM-229).
    settings: { attribution: { commit: '', pr: '', sessionUrl: false } },
    strictMcpConfig: true,
    mcpServers: { [HUB_SERVER]: hubServer(start.hub_tools, turn.callCore, start.commit_tool) },
  };
};

type Refusal = Pick<SDKAPIRetryMessage, 'error' | 'error_status' | 'max_retries'>;

const refusedBecause = ({ error, error_status }: Refusal) => {
  if (error === 'authentication_failed' || error_status === 401) {
    return 'The model provider did not accept the key';
  }

  if (error === 'billing_error' || error_status === 402) {
    return "The model provider refused the request because of the account's billing";
  }

  if (error === 'rate_limit' || error_status === 429) {
    return 'The model provider takes no more requests for now: the rate limit is reached';
  }

  if (error === 'overloaded' || error_status === 529) {
    return 'The model provider is overloaded';
  }

  return error_status === null ? 'The model provider could not be reached' : 'The model provider did not answer the request';
};

/**
 * What to say while Claude Code asks a provider that refuses again and again, which takes it minutes
 * and which it says to nobody (TEAM-231): once for each reason in a row, not at every attempt.
 */
export const refusals = () => {
  let said = '';

  return {
    /** The words for this attempt, or none when they were said already. */
    of: (refusal: Refusal): string | undefined => {
      const why = refusedBecause(refusal);

      if (why === said) {
        return undefined;
      }

      said = why;

      return `${why}${refusal.error_status === null ? '' : ` (${refusal.error_status})`}. Claude Code asks again by itself, up to ${refusal.max_retries} times.`;
    },
    /** The provider answered: the next refusal is news again. */
    over: () => {
      said = '';
    },
  };
};

/** One turn: the SDK's messages as the protocol's events. */
const run = async (start: Start, turn: Turn) => {
  const refused = refusals();

  for await (const message of query({ prompt: withoutMentions(start.prompt), options: optionsFor(start, turn) })) {
    if (message.type === 'system' && message.subtype === 'init') {
      turn.emit({ kind: 'session', session_id: message.session_id });
    }

    if (message.type === 'system' && message.subtype === 'api_retry') {
      const text = refused.of(message);

      if (text) {
        turn.emit({ kind: 'notice', text });
      }
    }

    if (message.type === 'assistant') {
      refused.over();

      for (const block of message.message.content) {
        if (block.type === 'text' && block.text.trim()) {
          turn.emit({ kind: 'assistant', text: block.text });
        }

        if (block.type === 'tool_use') {
          turn.emit({ kind: 'tool', name: block.name, detail: JSON.stringify(block.input).slice(0, DETAIL_LENGTH) });
        }
      }
    }

    if (message.type === 'result') {
      const models = Object.values(message.modelUsage ?? {});
      const sum = (pick: (usage: (typeof models)[number]) => number) => models.reduce((total, usage) => total + pick(usage), 0);

      turn.emit({
        kind: 'result',
        ok: message.subtype === 'success' && !message.is_error,
        summary: message.subtype === 'success' ? message.result : `${message.subtype}: ${message.errors.join('; ')}`,
        // Running totals of the session, as the SDK reports them.
        cost_usd: message.total_cost_usd,
        turns: message.num_turns,
        input_tokens: sum((usage) => usage.inputTokens + usage.cacheReadInputTokens + usage.cacheCreationInputTokens),
        output_tokens: sum((usage) => usage.outputTokens),
      });
    }
  }
};

export const claudeCode: Engine = { name: 'claude-code', run };
