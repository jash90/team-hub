// Written by the team-hub runner beside the config of an exploration on its requester's own Claude
// subscription (TEAM-157). An e2e StepExecutor whose model is the Claude Code login of the requester's
// desktop app: the app runs a helper with that login on a loopback address (TEAM_HUB_CLAUDE_BRIDGE,
// "<url>|<token>"), which runs each step's model and hands every tool call back here, where it runs on
// this run's browser. Nothing of the login is in this job: only the address and a token that dies with it.
//
// It needs e2e 0.26 or newer: `extend` and `answer` (explore runs a custom executor only through them),
// and `createGrammarTools`, `createVerdictTool` and `createProjectTools` of `e2e/agent`, which the config
// imports and hands over as `agent`.

const PROVIDER = 'claude-code';
const STEP_ENDED = 'The step has ended. Wait for the next instruction.';
const USAGE_LIMIT_SAID = '[runner] Claude usage limit; resets at ';
const DEFAULT_MAX_TURNS = 40;
// How the helper's session ends when Claude used every turn `maxTurns` allowed (the Agent SDK's result subtype).
const MAX_TURNS_REACHED = 'error_max_turns';

let usageLimitSaid = false;

/** The subscription's usage limit: said to the log once, and the step or answer ends with it. */
function usageLimit(resetsAt) {
  if (!usageLimitSaid) {
    usageLimitSaid = true;
    console.log(USAGE_LIMIT_SAID + (typeof resetsAt === 'number' ? String(resetsAt) : 'unknown'));
  }

  return new Error('Your Claude subscription reached its usage limit.');
}

const nonBlank = (part) => typeof part === 'string' && part.trim() !== '';

/** A tool's input schema as JSON Schema (zod 4's own projection); any object when it has none. */
function jsonSchemaOf(schema) {
  try {
    if (typeof schema?.toJSONSchema === 'function') {
      const { $schema, ...rest } = schema.toJSONSchema({ io: 'input' });

      return rest;
    }
  } catch {
    // A schema zod cannot project: any object, checked here before the tool runs.
  }

  return { type: 'object' };
}

/** A tool's output as MCP content: text, and a screenshot as an image. */
function contentOf(output) {
  if (typeof output === 'string') {
    return [{ type: 'text', text: output }];
  }

  if (output !== null && typeof output === 'object' && typeof output.text === 'string') {
    const content = [{ type: 'text', text: output.text }];

    if (output.pixels?.data) {
      content.push({ type: 'image', data: Buffer.from(output.pixels.data).toString('base64'), mimeType: output.pixels.mediaType });
    }

    return content;
  }

  return [{ type: 'text', text: JSON.stringify(output ?? null) }];
}

const failed = (callId, text) => ({ callId, isError: true, content: [{ type: 'text', text }] });

/**
 * Why a tool call would leave the app under test, when it would: `navigate` to another origin. e2e
 * gates no navigation by origin (`web({ allowedOrigins })` is gone), and an executor sees a page's path
 * only, never its origin, so a click that lands on another site (a "sign in with Google" button) cannot
 * be told apart: the rules ask the model to go back at once.
 */
export function leavesTheApp(name, input, appUrl) {
  if (name !== 'navigate' || typeof input?.url !== 'string') {
    return undefined;
  }

  let app;
  let target;

  try {
    app = new URL(appUrl);
    target = new URL(input.url, app);
  } catch {
    return undefined;
  }

  if (target.origin === app.origin) {
    return undefined;
  }

  return `navigate refused: ${target.origin} is not the app under test. Stay on ${app.origin}; use back to return if another site opened.`;
}

/** What the model is told of the app's bounds. */
function scopeRule(appUrl) {
  let origin;

  try {
    origin = new URL(appUrl).origin;
  } catch {
    return undefined;
  }

  return `Stay inside the app under test, ${origin}. Never open, follow or act on a page of another site: no sign-in with another provider (Google, Microsoft, Apple), no payment, social or help sites. When an action opened another site or tab, go back at once with back (or close_tab) and act on nothing there; report it as a finding when the app should not have gone there.`;
}

/** The job's side of the bridge: one POST, the token in its header. */
function bridgeClient(bridge) {
  const cut = typeof bridge === 'string' ? bridge.lastIndexOf('|') : -1;

  if (cut <= 0) {
    throw new Error('The desktop app gave this exploration no Claude bridge (TEAM_HUB_CLAUDE_BRIDGE).');
  }

  const url = bridge.slice(0, cut);
  const token = bridge.slice(cut + 1);

  return async (path, body, signal) => {
    const response = await fetch(`${url}${path}`, {
      method: 'POST',
      headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
      body: JSON.stringify(body),
      signal,
    });

    if (!response.ok) {
      throw new Error(`The desktop app's Claude helper answered ${response.status}: ${(await response.text()).slice(0, 300)}`);
    }

    return response.json();
  };
}

/**
 * The executor. `agent` is `e2e/agent`; `system` and `tools` are what the suite's default agent had
 * (its instructions with team-hub's brief, its own tools), which e2e refuses beside an executor.
 */
export function createClaudeExecutor({ agent, bridge, appUrl, model, system, tools }) {
  const post = bridgeClient(bridge);

  async function runStep(ctx, extraSystem, extraTools) {
    const verdict = agent.createVerdictTool(ctx.step.kind);
    let halted;
    let budgetError;
    const stopped = () => verdict.concluded() || halted !== undefined;
    const offered = {
      ...agent.createProjectTools(ctx, extraTools),
      ...agent.createGrammarTools(ctx, { guard: (body) => (stopped() ? Promise.resolve(STEP_ENDED) : body()) }),
      complete_step: verdict.tool,
    };
    const listed = Object.entries(offered).map(([name, offeredTool]) => ({ name, description: offeredTool.description ?? name, inputSchema: jsonSchemaOf(offeredTool.inputSchema) }));
    const rules = [
      agent.BASE_RULES,
      extraSystem,
      scopeRule(appUrl),
      agent.VERDICT_RULES,
      ctx.agentContext ? `Context:\n${ctx.agentContext}` : undefined,
      'Your tools are served as mcp__e2e__<name>; the rules above name them without that prefix. You have no other tools.',
    ].filter(nonBlank);

    // The opening message: the test, the step, its parameters and secrets, the ledger, the first screen.
    const parts = [];

    if (ctx.attempt?.titlePath?.length > 0) parts.push(`Test: ${ctx.attempt.titlePath.join(' › ')}`);
    parts.push(`${ctx.step.kind === 'assert' ? 'Assertion' : 'Step'}: ${ctx.step.instruction}`);
    if (ctx.step.params !== undefined) parts.push(`Step parameters:\n${JSON.stringify(ctx.step.params)}`);
    if (ctx.step.secrets?.length > 0) {
      parts.push(`Secrets to fill with type_secret, by name: ${ctx.step.secrets.map((secret) => `"${secret.name}" (${secret.purpose})`).join(', ')}.`);
    }
    if (ctx.ledger) parts.push(`Steps completed so far:\n${ctx.ledger}`);
    if (ctx.replayedPrefix) {
      parts.push(`A cached replay already did: ${ctx.replayedPrefix.replayedActions.join('; ')} (${ctx.replayedPrefix.stopReason}). Continue; do not redo them.`);
    }

    const opening = await offered.observe.execute({}, { toolCallId: 'opening', messages: [] });

    parts.push(typeof opening === 'string' ? opening : opening.text);

    const maxTurns = ctx.budgets?.maxModelCalls ?? DEFAULT_MAX_TURNS;
    const { id } = await post('/steps', { system: rules.join('\n\n'), prompt: parts.join('\n\n'), tools: listed, maxTurns }, ctx.signal);
    const onAbort = () => void post('/steps/stop', { id }).catch(() => undefined);
    const called = [];
    let lastText = '';
    let endedAs;
    let results = [];
    let stop = false;
    let limited;

    const runTool = async ({ callId, name, input }) => {
      const own = offered[name];

      called.push(name);

      if (own?.execute === undefined) {
        return failed(callId, `${name} is not offered in this step.`);
      }

      if (stopped()) {
        return failed(callId, STEP_ENDED);
      }

      const refused = leavesTheApp(name, input, appUrl);

      if (refused !== undefined) {
        return failed(callId, refused);
      }

      try {
        let parsed = input;

        if (typeof own.inputSchema?.safeParse === 'function') {
          const checked = own.inputSchema.safeParse(input ?? {});

          if (!checked.success) {
            return failed(callId, `${name}: invalid input: ${checked.error.message.slice(0, 500)}`);
          }

          parsed = checked.data;
        }

        const output = await own.execute(parsed, { toolCallId: callId, messages: [], abortSignal: ctx.signal });

        return { callId, content: contentOf(output) };
      } catch (error) {
        if (agent.isRuntimeHardStop?.(error)) {
          halted = error;

          return failed(callId, `The step has ended (${error.code}). Stop.`);
        }

        return failed(callId, `${name} failed: ${agent.redactSecrets(String(error?.message ?? error)).split('\n')[0]}`);
      }
    };

    ctx.signal.addEventListener('abort', onAbort, { once: true });

    try {
      for (;;) {
        const { events } = await post('/steps/next', { id, results, stop });
        let ended = false;

        results = [];

        for (const event of events) {
          if (event.kind === 'call') {
            results.push(await runTool(event));
          } else if (event.kind === 'model') {
            try {
              ctx.budgets.recordModelCall({ provider: PROVIDER, modelId: event.modelId ?? model, inputTokens: event.inputTokens, outputTokens: event.outputTokens, cacheReadTokens: event.cacheReadTokens, cacheWriteTokens: event.cacheWriteTokens, startedAt: event.startedAt, durationMs: event.durationMs });
            } catch (error) {
              budgetError ??= error;
            }
          } else if (event.kind === 'text') {
            lastText = event.text;
          } else if (event.kind === 'limited') {
            limited = event;
          } else if (event.kind === 'end') {
            ended = true;
            endedAs = event.subtype;
          }
        }

        if (ended) {
          break;
        }

        // A verdict, a hard stop or the budget: the call is answered, then the turn ends.
        stop = stopped() || budgetError !== undefined || ctx.signal.aborted;
      }
    } finally {
      ctx.signal.removeEventListener('abort', onAbort);
    }

    ctx.attachTranscript?.(`tools: ${called.join(', ')}\n${lastText}`);

    if (limited !== undefined) throw usageLimit(limited.resetsAt);
    if (halted !== undefined) throw halted;
    if (budgetError !== undefined && !verdict.concluded()) throw budgetError;

    const concluded = verdict.verdict();

    if (concluded) return concluded;
    if (ctx.signal.aborted) throw ctx.signal.reason ?? new Error('aborted');

    // Cut off by the step's budget of model calls, not ended by Claude: what the step ran out of (TEAM-164).
    if (endedAs === MAX_TURNS_REACHED) {
      return { status: 'failed', errorCode: 'STEP_BUDGET_EXHAUSTED', summary: `Claude used all ${maxTurns} model calls of the step without complete_step: ${agent.redactSecrets(lastText).slice(-300)}` };
    }

    return { status: 'failed', errorCode: 'STEP_NO_CONCLUSION', summary: `Claude ended its turn without complete_step: ${agent.redactSecrets(lastText).slice(-300)}` };
  }

  async function answer(question) {
    const images = question.images.map((image) => ({ mediaType: image.mediaType, data: Buffer.from(image.data).toString('base64') }));
    const replied = await post('/answer', { system: question.system, prompt: question.prompt, images }, question.signal);

    if (replied.limited !== undefined) {
      throw usageLimit(replied.limited.resetsAt);
    }

    return {
      text: replied.text,
      provider: PROVIDER,
      modelId: replied.modelId ?? model,
      inputTokens: replied.inputTokens,
      outputTokens: replied.outputTokens,
      durationMs: replied.durationMs,
    };
  }

  const executor = (extraSystem, extraTools) => ({
    name: 'team-hub-claude',
    cache: 'off',
    vision: true,
    runStep: (ctx) => runStep(ctx, extraSystem, extraTools),
    answer,
    // explore's rules and report_finding, kept beside the suite's own.
    extend: (extension) => executor([extraSystem, extension.system].filter(nonBlank).join('\n\n') || undefined, { ...extraTools, ...(extension.tools ?? {}) }),
  });

  return executor(nonBlank(system) ? system : undefined, tools ?? {});
}
