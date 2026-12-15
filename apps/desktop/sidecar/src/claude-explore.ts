/**
 * The model of an exploration on its requester's own Claude subscription (TEAM-157): the Claude
 * Code login of this computer, run through the Claude Agent SDK for `e2e explore` in a test job.
 *
 * Why a helper beside the job, and not the SDK inside it: a test job's environment is emptied and
 * its home is the job's folder (apps/desktop/core/src/jobs.rs, `environment`), so Claude Code
 * started there would not find the person's login (on macOS it is in the keychain, elsewhere in
 * `~/.claude`), and the suite would have to install the SDK and its program (about 350 MB). Handing
 * the login, or a token of it, to the job would hand it to the repository's code. So the desktop
 * app starts this helper with the person's own environment, minus every variable that would put a
 * key, a token or another provider in the login's place (`loginEnvironment`), and the job reaches
 * it on a loopback address with a bearer token of its own, which the job holds only while it runs.
 *
 * The job's executor (apps/desktop/core/src/claude_executor.mjs) sends text, screenshots and the
 * JSON Schemas of its tools; the helper decides everything else: no built-in tool, no setting, hook,
 * plugin or MCP server of the person's, an empty folder to work in. A tool the model calls is handed
 * back to the executor, which runs it on the job's browser (`/steps/next`), so the job serves
 * nothing and needs nothing but `fetch`.
 *
 *   POST /answer      { system, prompt, images: [{ data (base64), mediaType }] }
 *                     → { text, modelId?, inputTokens?, outputTokens?, durationMs } | { limited: { resetsAt } }
 *   POST /steps       { system, prompt, tools: [{ name, description, inputSchema }], maxTurns }  → { id }
 *   POST /steps/next  { id, results: [{ callId, content, isError? }], stop? }  → { events: StepEvent[] }
 *   POST /steps/stop  { id }  → {}
 *
 * The subscription's usage limit (`rate_limit_event` with `status: "rejected"`) is said to the desktop
 * app as a `limited` line on standard output, with when it resets: the app gives the job back and
 * pauses the subscription until then.
 */
import { randomUUID, timingSafeEqual } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { createSdkMcpServer, type Options, query, type SDKMessage, type SDKUserMessage, tool } from '@anthropic-ai/claude-agent-sdk';
import { z } from 'zod';

/** What the helper tells the desktop app, one JSON object per line on standard output. */
export type Said =
  | { kind: 'probe'; subscription: boolean; subscriptionType?: string; why?: string }
  | { kind: 'listening'; url: string }
  | { kind: 'limited'; resetsAt: number | null };

/** What a step tells the executor, in order. */
export type StepEvent =
  | { kind: 'call'; callId: string; name: string; input: unknown }
  | { kind: 'model'; modelId?: string; inputTokens: number; outputTokens?: number; cacheReadTokens?: number; cacheWriteTokens?: number; startedAt: string; durationMs: number }
  | { kind: 'text'; text: string }
  | { kind: 'limited'; resetsAt: number | null }
  | { kind: 'end'; subtype: string };

export type ToolContent = { type: 'text'; text: string } | { type: 'image'; data: string; mimeType: string };
export type ToolResult = { content: ToolContent[]; isError?: boolean };
export type ListedTool = { name: string; description: string; inputSchema: unknown };
export type StepRequest = { system: string; prompt: string; tools: ListedTool[]; maxTurns?: number };
export type AnswerRequest = { system: string; prompt: string; images?: { data: string; mediaType: string }[] };

const SERVER = 'e2e';
const CLIENT_APP = 'team-hub-desktop/0.1.0';
/** The login probe gives up after this long: Claude Code did not start. */
const PROBE_TIMEOUT_MS = 60_000;
/** A step's model turns when the executor names none. */
const DEFAULT_MAX_TURNS = 40;
/** `/steps/next` answers with no events after this long, and the executor asks again. */
const POLL_MS = 60_000;
/** The largest request body: an answer's screenshots. */
const MAX_BODY_BYTES = 64 * 1024 * 1024;

/**
 * The variables that would put something in the place of the person's own Claude Code login: an
 * API key, a token, a gateway's base URL, another provider (Bedrock, Vertex), the variables of a
 * Claude Code session the app was started from; and the job's own (`E2E_*`) and the app's
 * (`TEAM_HUB_*`). `CLAUDE_CONFIG_DIR` stays: it says where the person keeps their login.
 */
const NOT_THE_LOGIN = [/^ANTHROPIC_/, /^CLAUDE_CODE_/, /^CLAUDECODE$/, /^AWS_BEARER_TOKEN_BEDROCK$/, /^E2E_/, /^TEAM_HUB_/];

/** The person's own environment, without `NOT_THE_LOGIN`. */
export const loginEnvironment = (env: NodeJS.ProcessEnv = process.env): Record<string, string> => {
  const kept: Record<string, string> = {};

  for (const [name, value] of Object.entries(env)) {
    if (value !== undefined && !NOT_THE_LOGIN.some((pattern) => pattern.test(name))) {
      kept[name] = value;
    }
  }

  return { ...kept, CLAUDE_AGENT_SDK_CLIENT_APP: CLIENT_APP };
};

/**
 * Whether Claude Code is signed in to a Claude subscription, not with an API key: no key source
 * (none, or not said), Anthropic itself as the provider, and a subscription named. With a key the
 * account says `apiKeySource: "ANTHROPIC_API_KEY"` and names no subscription.
 */
export const isSubscription = (account: { apiKeySource?: string; apiProvider?: string; subscriptionType?: string }) =>
  (account.apiKeySource ?? 'none') === 'none' && account.apiProvider === 'firstParty' && typeof account.subscriptionType === 'string' && account.subscriptionType.trim() !== '';

/** A rate-limit message that says the subscription's limit is reached: when it resets, else null. */
export const rejected = (message: SDKMessage): { resetsAt: number | null } | undefined => {
  if (message.type !== 'rate_limit_event' || message.rate_limit_info.status !== 'rejected') {
    return undefined;
  }

  const resetsAt = message.rate_limit_info.resetsAt;

  return { resetsAt: typeof resetsAt === 'number' && Number.isFinite(resetsAt) && resetsAt > 0 ? Math.round(resetsAt) : null };
};

/** What every query of the helper runs with: nothing of the person's but the login, nothing to approve. */
const fixedOptions = (cwd: string, abortController: AbortController, model?: string): Options => ({
  ...(model ? { model } : {}),
  cwd,
  abortController,
  env: loginEnvironment(),
  tools: [],
  mcpServers: {},
  strictMcpConfig: true,
  settingSources: [],
  persistSession: false,
  permissionMode: 'dontAsk',
  canUseTool: async (name) => ({ behavior: 'deny', message: `${name} is not offered here.` }),
});

const withFolder = async <T>(label: string, body: (folder: string) => Promise<T>) => {
  const folder = mkdtempSync(join(tmpdir(), `team-hub-claude-${label}-`));

  try {
    return await body(folder);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
};

const said = (error: unknown) => (error instanceof Error ? error.message : String(error));

/**
 * The login probe: asks Claude Code who it is signed in as, without a message, so no model call is
 * made and nothing of the subscription is used.
 */
export const probe = (): Promise<Said> =>
  withFolder('probe', async (folder) => {
    const abortController = new AbortController();
    let release = () => {};
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    // No message ever comes: the account is asked for while Claude Code waits for one.
    const silence = (async function* (): AsyncGenerator<SDKUserMessage> {
      await held;
    })();
    const timer = setTimeout(() => abortController.abort(), PROBE_TIMEOUT_MS);
    const running = query({ prompt: silence, options: fixedOptions(folder, abortController) });

    try {
      const account = await running.accountInfo();

      if (isSubscription(account)) {
        return { kind: 'probe', subscription: true, subscriptionType: account.subscriptionType };
      }

      const why =
        account.apiKeySource && account.apiKeySource !== 'none'
          ? `Claude Code on this computer signs in with ${account.apiKeySource}, not with a Claude subscription`
          : 'Claude Code on this computer is not signed in with a Claude subscription';

      return { kind: 'probe', subscription: false, why };
    } catch (error) {
      return { kind: 'probe', subscription: false, why: `Claude Code could not be asked: ${said(error)}` };
    } finally {
      clearTimeout(timer);
      release();
      abortController.abort();
    }
  });

// ---------------------------------------------------------------------------------------------
// Answers: one question, no tools, the JSON its schema asks for.

const SCHEMA_MARK = 'Response schema (JSON Schema):\n';
const ENVELOPE = ['found', 'value', 'missing'];

type JsonObject = Record<string, unknown>;

const isObject = (value: unknown): value is JsonObject => typeof value === 'object' && value !== null && !Array.isArray(value);

/** The JSON Schema e2e puts at the end of a question's prompt, when it puts one there. */
export const responseSchema = (prompt: string): JsonObject | undefined => {
  const at = prompt.lastIndexOf(SCHEMA_MARK);

  if (at < 0) {
    return undefined;
  }

  try {
    const parsed: unknown = JSON.parse(prompt.slice(at + SCHEMA_MARK.length));

    return isObject(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
};

/** Whether the schema is e2e's extraction envelope (`agent-extract-2`): `{ found, value, missing }`. */
export const isEnvelope = (schema: JsonObject | undefined) =>
  schema !== undefined && Array.isArray(schema.required) && ENVELOPE.every((key) => (schema.required as unknown[]).includes(key)) && isObject(schema.properties) && ENVELOPE.every((key) => key in (schema.properties as JsonObject));

/**
 * Whether a question is one of e2e's extractions (`agent.extract`, which explore's planner asks), which
 * the runner takes only in the envelope. e2e appends the envelope's schema only when it can project the
 * caller's schema to JSON Schema, which needs the AI SDK in the suite; its request text says it always
 * (`EXTRACT_REQUEST`).
 */
export const asksForEnvelope = (prompt: string, schema: JsonObject | undefined) =>
  isEnvelope(schema) || (prompt.includes('Extract the requested data from the observation.') && prompt.includes('"found": true, "value":'));

/**
 * How the reply must look, said plainly. Without it Claude answered an extraction with the value
 * alone, the runner refused it, and every plan cost two calls (the spike).
 */
export const answerRules = (schema: JsonObject | undefined, envelope = isEnvelope(schema)) => {
  if (envelope) {
    return [
      'Reply with one JSON object and nothing else, with exactly the keys "found", "value" and "missing", as the request says.',
      'What you extracted goes inside "value": {"found": true, "value": <the extracted value>, "missing": null}.',
      'When the evidence cannot answer: {"found": false, "value": null, "missing": "<what the evidence lacks>"}.',
      'Never reply with the extracted value alone.',
    ].join(' ');
  }

  const required = Array.isArray(schema?.required) ? (schema.required as unknown[]).filter((key): key is string => typeof key === 'string') : [];

  if (schema !== undefined && required.length > 0) {
    return `Reply with one JSON object and nothing else, valid against the response schema at the end of the message from its top level: it has the keys ${required.map((key) => JSON.stringify(key)).join(', ')}.`;
  }

  return 'Reply with exactly the JSON value the message asks for and nothing else.';
};

/** The reply as JSON: alone, or in a code fence. */
const parsedReply = (text: string): { value: unknown } | undefined => {
  const trimmed = text.trim();
  const fenced = /^```(?:json)?\s*([\s\S]*?)\s*```$/i.exec(trimmed);

  try {
    return { value: JSON.parse(fenced ? fenced[1] : trimmed) };
  } catch {
    return undefined;
  }
};

/**
 * The reply as the schema wants it: an extraction answered with the value alone is put into the
 * envelope (found, the value, nothing missing); e2e still checks the value against its own schema.
 * Anything else is left as it is.
 */
export const shapedAnswer = (text: string, envelope: boolean) => {
  if (!envelope) {
    return text;
  }

  const reply = parsedReply(text);

  if (reply === undefined || (isObject(reply.value) && 'found' in reply.value)) {
    return text;
  }

  return JSON.stringify({ found: true, value: reply.value, missing: null });
};

const userMessage = (content: unknown[]): SDKUserMessage => ({ type: 'user', message: { role: 'user', content }, parent_tool_use_id: null, session_id: '' }) as SDKUserMessage;

const once = async function* (message: SDKUserMessage) {
  yield message;
};

type Usage = { input_tokens?: number; output_tokens?: number; cache_read_input_tokens?: number; cache_creation_input_tokens?: number };

const inputTokens = (usage: Usage) => (usage.input_tokens ?? 0) + (usage.cache_read_input_tokens ?? 0) + (usage.cache_creation_input_tokens ?? 0);

/** One question: a fresh query with no tools and one turn, its images beside its text. */
export const answer = (request: AnswerRequest, model: string, signal: AbortSignal, onLimited: (resetsAt: number | null) => void) =>
  withFolder('answer', async (folder) => {
    const started = Date.now();
    const schema = responseSchema(request.prompt);
    const envelope = asksForEnvelope(request.prompt, schema);
    const abortController = new AbortController();
    const onAbort = () => abortController.abort();
    const content = [
      { type: 'text', text: request.prompt },
      ...(request.images ?? []).map((image) => ({ type: 'image', source: { type: 'base64', media_type: image.mediaType, data: image.data } })),
    ];
    let text = '';
    let usage: Usage = {};
    let modelId: string | undefined;
    let limited: { resetsAt: number | null } | undefined;

    signal.addEventListener('abort', onAbort, { once: true });

    try {
      const running = query({
        prompt: once(userMessage(content)),
        options: {
          ...fixedOptions(folder, abortController, model),
          systemPrompt: `${request.system}\n\nYou have no tools and need none. ${answerRules(schema, envelope)}`,
          maxTurns: 1,
        },
      });

      for await (const message of running) {
        limited ??= rejected(message);

        if (limited !== undefined) {
          onLimited(limited.resetsAt);
          abortController.abort();
          break;
        }

        if (message.type === 'assistant') {
          modelId = message.message.model;
          usage = (message.message.usage as Usage | undefined) ?? usage;

          for (const block of message.message.content) {
            if (block.type === 'text') {
              text += block.text;
            }
          }
        }

        if (message.type === 'result') {
          usage = (message.usage as Usage | undefined) ?? usage;
        }
      }
    } catch (error) {
      if (limited === undefined) {
        throw error;
      }
    } finally {
      signal.removeEventListener('abort', onAbort);
    }

    if (limited !== undefined) {
      return { limited };
    }

    return { text: shapedAnswer(text, envelope), modelId, inputTokens: inputTokens(usage), outputTokens: usage.output_tokens, durationMs: Date.now() - started };
  });

// ---------------------------------------------------------------------------------------------
// Steps: one query per step, its tools run by the executor.

/** The raw zod shape the SDK's `tool()` wants, from a tool's JSON Schema; none when it has no properties. */
export const shapeOf = (inputSchema: unknown) => {
  try {
    const schema = z.fromJSONSchema(inputSchema as Parameters<typeof z.fromJSONSchema>[0]);

    return schema instanceof z.ZodObject ? (schema.shape as z.ZodRawShape) : {};
  } catch {
    return {};
  }
};

/** What a step's model run is handed: to call a tool (on the executor), and to tell the executor something. */
export type StepHooks = {
  callTool: (name: string, input: unknown) => Promise<ToolResult>;
  emit: (event: StepEvent) => void;
  onLimited: (resetsAt: number | null) => void;
  /** Set by the run: ends the model's turn now (a verdict came, the step was stopped). */
  interrupt: { now: () => void };
};

/** How a step's run ended before anything said otherwise. */
const NOT_YET_ENDED = 'ended';

/**
 * How a step's run ended when its query threw. A result (or the usage limit) seen before the throw
 * stays its end: the CLI exits non-zero after an error result such as `error_max_turns`, and the SDK
 * throws on that exit, which would hide from the executor that the step ran out of turns (TEAM-164).
 */
export const endAfterThrow = (ended: string, error: unknown, aborted: boolean) =>
  ended !== NOT_YET_ENDED ? ended : aborted ? 'stopped' : `error: ${said(error)}`;

/** Runs one step's model to its end; returns how it ended. */
export type StepRun = (request: StepRequest, model: string, signal: AbortSignal, hooks: StepHooks) => Promise<string>;

/** The step's model on the Agent SDK: its tools on an in-process MCP server, each call handed to the executor. */
export const sdkStep: StepRun = (request, model, signal, hooks) =>
  withFolder('step', async (folder) => {
    const abortController = new AbortController();
    const onAbort = () => abortController.abort();
    const server = createSdkMcpServer({
      name: SERVER,
      version: '1.0.0',
      alwaysLoad: true,
      tools: request.tools.map((listed) => tool(listed.name, listed.description, shapeOf(listed.inputSchema), async (input) => hooks.callTool(listed.name, input))),
    });
    const running = query({
      prompt: once(userMessage([{ type: 'text', text: request.prompt }])),
      options: {
        ...fixedOptions(folder, abortController, model),
        systemPrompt: request.system,
        mcpServers: { [SERVER]: server },
        // Its own tools, and nothing else: `dontAsk` refuses the rest without asking anyone.
        allowedTools: [`mcp__${SERVER}__*`],
        canUseTool: undefined,
        maxTurns: request.maxTurns ?? DEFAULT_MAX_TURNS,
      },
    });
    const seen = new Set<string>();
    let turnStarted = Date.now();
    let ended = NOT_YET_ENDED;

    hooks.interrupt.now = () => void running.interrupt().catch(() => undefined);
    signal.addEventListener('abort', onAbort, { once: true });

    try {
      for await (const message of running) {
        const limited = rejected(message);

        if (limited !== undefined) {
          hooks.onLimited(limited.resetsAt);
          hooks.emit({ kind: 'limited', resetsAt: limited.resetsAt });
          ended = 'limited';
          abortController.abort();
          break;
        }

        if (message.type === 'assistant') {
          for (const block of message.message.content) {
            if (block.type === 'text' && block.text.trim()) {
              hooks.emit({ kind: 'text', text: block.text });
            }
          }

          // One model call per message, however many content blocks it streams in.
          if (!seen.has(message.message.id)) {
            const usage = (message.message.usage as Usage | undefined) ?? {};

            seen.add(message.message.id);
            hooks.emit({
              kind: 'model',
              modelId: message.message.model,
              inputTokens: inputTokens(usage),
              outputTokens: usage.output_tokens,
              cacheReadTokens: usage.cache_read_input_tokens,
              cacheWriteTokens: usage.cache_creation_input_tokens,
              startedAt: new Date(turnStarted).toISOString(),
              durationMs: Date.now() - turnStarted,
            });
          }
        }

        if (message.type === 'user') {
          turnStarted = Date.now();
        }

        if (message.type === 'result') {
          ended = message.subtype;
        }
      }
    } catch (error) {
      ended = endAfterThrow(ended, error, signal.aborted);
    } finally {
      signal.removeEventListener('abort', onAbort);
    }

    return ended;
  });

/** One step, between the model's run and the executor's polls. */
class Step {
  readonly id = randomUUID();
  readonly abort = new AbortController();
  private events: StepEvent[] = [];
  private wake: (() => void) | undefined;
  private pending = new Map<string, (result: ToolResult) => void>();
  private interrupt = { now: () => {} };
  ended = false;

  start(request: StepRequest, model: string, run: StepRun, onLimited: (resetsAt: number | null) => void) {
    const hooks: StepHooks = {
      callTool: (name, input) => {
        if (this.ended || this.abort.signal.aborted) {
          return Promise.resolve({ content: [{ type: 'text', text: 'The step has ended.' }], isError: true });
        }

        const callId = randomUUID();

        return new Promise<ToolResult>((resolve) => {
          this.pending.set(callId, resolve);
          this.push({ kind: 'call', callId, name, input });
        });
      },
      emit: (event) => this.push(event),
      onLimited,
      interrupt: this.interrupt,
    };

    void run(request, model, this.abort.signal, hooks)
      .catch((error: unknown) => `error: ${said(error)}`)
      .then((subtype) => {
        this.ended = true;

        for (const resolve of this.pending.values()) {
          resolve({ content: [{ type: 'text', text: 'The step has ended.' }], isError: true });
        }

        this.pending.clear();
        this.push({ kind: 'end', subtype });
      });
  }

  private push(event: StepEvent) {
    this.events.push(event);
    this.wake?.();
  }

  /** Hands the executor's results to the calls that wait for them, then waits for what comes next. */
  async next(results: { callId: string; content: ToolContent[]; isError?: boolean }[], stop: boolean): Promise<StepEvent[]> {
    for (const result of results) {
      const resolve = this.pending.get(result.callId);

      this.pending.delete(result.callId);
      resolve?.({ content: result.content, ...(result.isError ? { isError: true } : {}) });
    }

    if (stop && !this.ended) {
      // After the results are in: the verdict's call is answered, then the turn ends.
      setImmediate(() => this.interrupt.now());
    }

    if (this.events.length === 0) {
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, POLL_MS);

        this.wake = () => {
          clearTimeout(timer);
          resolve();
        };
      });
      this.wake = undefined;
    }

    return this.events.splice(0);
  }

  stop() {
    this.abort.abort();
    this.interrupt.now();
  }
}

// ---------------------------------------------------------------------------------------------
// The bridge: the loopback server the job's executor talks to.

const readBody = (request: IncomingMessage) =>
  new Promise<unknown>((resolve, reject) => {
    const chunks: Buffer[] = [];
    let size = 0;

    request.on('data', (chunk: Buffer) => {
      size += chunk.length;

      if (size > MAX_BODY_BYTES) {
        reject(new Error('The request is too large.'));
        request.destroy();
      } else {
        chunks.push(chunk);
      }
    });
    request.on('end', () => {
      try {
        resolve(chunks.length === 0 ? {} : JSON.parse(Buffer.concat(chunks).toString('utf8')));
      } catch {
        reject(new Error('The request is not JSON.'));
      }
    });
    request.on('error', reject);
  });

const reply = (response: ServerResponse, status: number, body: unknown) => {
  response.writeHead(status, { 'content-type': 'application/json' });
  response.end(JSON.stringify(body));
};

/** Whether the request carries the token, compared in constant time. */
export const authorized = (header: string | undefined, token: string) => {
  const given = Buffer.from(header ?? '');
  const wanted = Buffer.from(`Bearer ${token}`);

  return given.length === wanted.length && timingSafeEqual(given, wanted);
};

export type BridgeOptions = {
  token: string;
  model: string;
  /** Said to the desktop app (standard output). */
  say: (line: Said) => void;
  /** The step's model; the SDK unless a test stands in for it. */
  run?: StepRun;
  /** The answer's model; the SDK unless a test stands in for it. */
  ask?: typeof answer;
};

/** Starts the bridge on a loopback port; says `listening` with its address once it takes requests. */
export const bridge = (options: BridgeOptions): Promise<Server> => {
  const steps = new Map<string, Step>();
  const run = options.run ?? sdkStep;
  const ask = options.ask ?? answer;
  let limited: { resetsAt: number | null } | undefined;
  // Said once per job: the desktop app pauses the subscription on the first. From then on nothing more
  // is asked of Claude for this job: each step and answer ends at once with the limit.
  const onLimited = (resetsAt: number | null) => {
    if (limited === undefined) {
      limited = { resetsAt };
      options.say({ kind: 'limited', resetsAt });
    }
  };
  const atTheLimit: StepRun = async (_request, _model, _signal, hooks) => {
    hooks.emit({ kind: 'limited', resetsAt: limited?.resetsAt ?? null });

    return 'limited';
  };
  const step = (body: JsonObject) => {
    const found = typeof body.id === 'string' ? steps.get(body.id) : undefined;

    if (found === undefined) {
      throw Object.assign(new Error('No such step.'), { status: 404 });
    }

    return found;
  };

  const server = createServer((request, response) => {
    if (request.method !== 'POST') {
      return reply(response, 405, { error: 'Only POST.' });
    }

    if (!authorized(request.headers.authorization, options.token)) {
      return reply(response, 401, { error: 'Not this job.' });
    }

    const closed = new AbortController();

    response.on('close', () => closed.abort());

    void readBody(request)
      .then(async (raw) => {
        const body = isObject(raw) ? raw : {};

        switch (request.url) {
          case '/answer':
            if (limited !== undefined) {
              return reply(response, 200, { limited });
            }

            return reply(response, 200, await ask(body as AnswerRequest, options.model, closed.signal, onLimited));
          case '/steps': {
            const started = new Step();

            if (!Array.isArray(body.tools) || typeof body.system !== 'string' || typeof body.prompt !== 'string') {
              return reply(response, 400, { error: 'A step needs system, prompt and tools.' });
            }

            steps.set(started.id, started);
            started.start(body as StepRequest, options.model, limited === undefined ? run : atTheLimit, onLimited);

            return reply(response, 200, { id: started.id });
          }
          case '/steps/next': {
            const current = step(body);
            const results = Array.isArray(body.results) ? (body.results as { callId: string; content: ToolContent[]; isError?: boolean }[]) : [];
            const events = await current.next(results, body.stop === true);

            if (current.ended && events.some((event) => event.kind === 'end')) {
              steps.delete(current.id);
            }

            return reply(response, 200, { events });
          }
          case '/steps/stop': {
            const current = steps.get(typeof body.id === 'string' ? body.id : '');

            current?.stop();

            return reply(response, 200, {});
          }
          default:
            return reply(response, 404, { error: 'No such request.' });
        }
      })
      .catch((error: unknown) => {
        const status = typeof (error as { status?: unknown })?.status === 'number' ? (error as { status: number }).status : 500;

        if (!response.headersSent) {
          reply(response, status, { error: said(error) });
        }
      });
  });

  server.on('close', () => {
    for (const current of steps.values()) {
      current.stop();
    }
  });

  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();

      if (address === null || typeof address === 'string') {
        reject(new Error('The bridge has no port.'));
        return;
      }

      options.say({ kind: 'listening', url: `http://127.0.0.1:${address.port}` });
      resolve(server);
    });
  });
};
