// The Claude explore helper without Claude (TEAM-157): the environment it starts Claude Code with, how
// it tells a subscription from a key, the answer's JSON shape, the step's tool calls relayed to the job's
// executor through the bridge, and the usage limit said once to the desktop app.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { answerRules, asksForEnvelope, authorized, bridge, endAfterThrow, isSubscription, loginEnvironment, rejected, responseSchema, type Said, shapedAnswer, shapeOf, type StepRun } from '../src/claude-explore.ts';

const ENVELOPE_SCHEMA = {
  type: 'object',
  additionalProperties: false,
  required: ['found', 'value', 'missing'],
  properties: { found: { type: 'boolean' }, value: { anyOf: [{ type: 'object' }, { type: 'null' }] }, missing: { type: ['string', 'null'] } },
};
const question = (schema: unknown) => `Extract the next step.\n\nResponse schema (JSON Schema):\n${JSON.stringify(schema)}`;

test('Claude Code starts with the person’s own environment, without anything that would replace their login', () => {
  const env = loginEnvironment({
    HOME: '/Users/daria',
    PATH: '/usr/bin',
    CLAUDE_CONFIG_DIR: '/Users/daria/.claude-work',
    ANTHROPIC_API_KEY: 'sk-ant-key',
    ANTHROPIC_BASE_URL: 'https://gateway.example',
    CLAUDE_CODE_OAUTH_TOKEN: 'oat-token',
    CLAUDE_CODE_USE_BEDROCK: '1',
    CLAUDECODE: '1',
    AWS_BEARER_TOKEN_BEDROCK: 'bedrock',
    E2E_OAUTH_CREDENTIALS: '{}',
    TEAM_HUB_TOKEN: 'th_secret',
  });

  assert.deepEqual(env, { HOME: '/Users/daria', PATH: '/usr/bin', CLAUDE_CONFIG_DIR: '/Users/daria/.claude-work', CLAUDE_AGENT_SDK_CLIENT_APP: 'team-hub-desktop/0.1.0' });
});

test('a subscription is told from an API key by the account Claude Code reports', () => {
  // As seen on a computer signed in with a subscription: no key source at all.
  assert.equal(isSubscription({ subscriptionType: 'Claude Max', apiProvider: 'firstParty' }), true);
  assert.equal(isSubscription({ subscriptionType: 'Claude Max', apiProvider: 'firstParty', apiKeySource: 'none' }), true);
  // As seen with ANTHROPIC_API_KEY set: a key source, no subscription.
  assert.equal(isSubscription({ apiKeySource: 'ANTHROPIC_API_KEY', apiProvider: 'firstParty' }), false);
  assert.equal(isSubscription({ subscriptionType: 'Claude Max', apiProvider: 'firstParty', apiKeySource: 'ANTHROPIC_API_KEY' }), false);
  assert.equal(isSubscription({ subscriptionType: 'Claude Max', apiProvider: 'bedrock' }), false);
  assert.equal(isSubscription({ apiProvider: 'firstParty' }), false);
});

// e2e 0.26.1's EXTRACT_REQUEST, which opens every extraction (explore's planner asks one per step).
const EXTRACT_REQUEST = [
  'Extract the requested data from the observation.',
  'Respond with one JSON object and nothing else: no prose, no code fence.',
  'When the observation shows the requested data, respond with { "found": true, "value": <the data>, "missing": null }.',
].join('\n');

test('an extraction is answered in e2e’s envelope on the first try', () => {
  const schema = responseSchema(question(ENVELOPE_SCHEMA));

  assert.deepEqual(schema, ENVELOPE_SCHEMA);
  assert.equal(asksForEnvelope(question(ENVELOPE_SCHEMA), schema), true);
  assert.match(answerRules(schema), /exactly the keys "found", "value" and "missing"/);
  // The value alone, as Claude answered in the spike, goes into the envelope.
  assert.deepEqual(JSON.parse(shapedAnswer('{"decision":"step","instruction":"Open the cart"}', true)), { found: true, value: { decision: 'step', instruction: 'Open the cart' }, missing: null });
  assert.deepEqual(JSON.parse(shapedAnswer('```json\n{"decision":"stop"}\n```', true)), { found: true, value: { decision: 'stop' }, missing: null });
  // An envelope stays as it is, and so does what is no JSON (the runner says why it refuses it).
  assert.equal(shapedAnswer('{"found":false,"value":null,"missing":"no cart"}', true), '{"found":false,"value":null,"missing":"no cart"}');
  assert.equal(shapedAnswer('I cannot tell.', true), 'I cannot tell.');

  // Without the AI SDK in the suite e2e sends no schema, only its request text: still an extraction.
  const planner = `${EXTRACT_REQUEST}\n\n<instruction>Decide the next step: {"decision": "step" | "finish", "title": "", "instruction": ""}.</instruction>`;
  assert.equal(responseSchema(planner), undefined);
  assert.equal(asksForEnvelope(planner, undefined), true);
  assert.match(answerRules(undefined, true), /Never reply with the extracted value alone/);

  // Another schema names its own keys, and its answer is never wrapped.
  const verdict = responseSchema(question({ type: 'object', required: ['protocolVersion', 'verdict'], properties: { protocolVersion: {}, verdict: {} } }));
  assert.equal(asksForEnvelope(question({ type: 'object', required: ['protocolVersion', 'verdict'] }), verdict), false);
  assert.match(answerRules(verdict), /"protocolVersion", "verdict"/);
  assert.equal(shapedAnswer('{"verdict":"pass"}', false), '{"verdict":"pass"}');
  assert.equal(responseSchema('No schema here.'), undefined);
});

test('only a rejected rate limit is the usage limit, with when it resets', () => {
  const event = (info: Record<string, unknown>) => ({ type: 'rate_limit_event', rate_limit_info: info, uuid: 'u', session_id: 's' }) as unknown as Parameters<typeof rejected>[0];

  // As seen on every turn of the spike: allowed, its overage refused.
  assert.equal(rejected(event({ status: 'allowed', resetsAt: 1797253200, rateLimitType: 'five_hour', overageStatus: 'rejected' })), undefined);
  assert.equal(rejected(event({ status: 'allowed_warning', resetsAt: 1797253200 })), undefined);
  assert.deepEqual(rejected(event({ status: 'rejected', resetsAt: 1797253200, rateLimitType: 'five_hour' })), { resetsAt: 1797253200 });
  assert.deepEqual(rejected(event({ status: 'rejected' })), { resetsAt: null });
  assert.equal(rejected({ type: 'assistant' } as unknown as Parameters<typeof rejected>[0]), undefined);
});

test('a tool’s JSON Schema becomes the shape the SDK offers', () => {
  const shape = shapeOf({ type: 'object', properties: { target: { type: 'string', description: 'Node id' }, times: { type: 'integer' } }, required: ['target'] });

  assert.deepEqual(Object.keys(shape).sort(), ['target', 'times']);
  assert.deepEqual(shapeOf({ type: 'object', properties: {} }), {});
  assert.deepEqual(shapeOf('not a schema'), {});
});

test('only a request with the job’s token is taken', () => {
  assert.equal(authorized('Bearer abc123abc123abc123', 'abc123abc123abc123'), true);
  assert.equal(authorized('Bearer abc123abc123abc124', 'abc123abc123abc123'), false);
  assert.equal(authorized(undefined, 'abc123abc123abc123'), false);
});

test('a step’s tool calls go to the job’s executor and back, and the usage limit is said once', async () => {
  const said: Said[] = [];
  const token = 'job-token-0123456789';
  // The model: calls observe, then complete_step, then meets the usage limit.
  let runs = 0;
  const run: StepRun = async (request, model, _signal, hooks) => {
    runs += 1;
    assert.equal(runs, 1, 'Claude is asked nothing after the limit');
    assert.equal(model, 'claude-opus-5-5');
    assert.deepEqual(
      request.tools.map((listed) => listed.name),
      ['observe', 'complete_step'],
    );
    hooks.emit({ kind: 'model', modelId: model, inputTokens: 1200, outputTokens: 40, startedAt: new Date().toISOString(), durationMs: 900 });
    const observed = await hooks.callTool('observe', {});
    assert.deepEqual(observed, { content: [{ type: 'text', text: 'Cart: 2 items' }] });
    const concluded = await hooks.callTool('complete_step', { status: 'passed', summary: 'The cart shows 2 items.' });
    assert.equal(concluded.isError, undefined);
    hooks.onLimited(1797253200);
    hooks.onLimited(1797253999);
    hooks.emit({ kind: 'limited', resetsAt: 1797253200 });

    return 'limited';
  };
  const server = await bridge({ token, model: 'claude-opus-5-5', say: (line) => said.push(line), run });

  try {
    const listening = said.find((line) => line.kind === 'listening');
    assert.ok(listening && listening.kind === 'listening' && listening.url.startsWith('http://127.0.0.1:'));
    const post = async (path: string, body: unknown, as = token) => {
      const response = await fetch(`${listening.url}${path}`, { method: 'POST', headers: { authorization: `Bearer ${as}` }, body: JSON.stringify(body) });

      return { status: response.status, body: (await response.json()) as Record<string, unknown> };
    };

    assert.equal((await post('/steps', {}, 'not-the-token')).status, 401);

    const tools = [
      { name: 'observe', description: 'Look again', inputSchema: { type: 'object', properties: {} } },
      { name: 'complete_step', description: 'The verdict', inputSchema: { type: 'object', properties: { status: { type: 'string' } } } },
    ];
    const { body: started } = await post('/steps', { system: 'rules', prompt: 'Step: open the cart', tools, maxTurns: 5 });
    const id = started.id as string;
    let next = await post('/steps/next', { id, results: [] });
    let events = next.body.events as { kind: string; callId?: string; name?: string }[];
    assert.deepEqual(events.map((event) => event.kind), ['model', 'call']);
    const observe = events[1];
    assert.equal(observe.name, 'observe');

    next = await post('/steps/next', { id, results: [{ callId: observe.callId, content: [{ type: 'text', text: 'Cart: 2 items' }] }] });
    events = next.body.events as { kind: string; callId?: string; name?: string }[];
    assert.deepEqual(events.map((event) => `${event.kind}:${event.name ?? ''}`), ['call:complete_step']);

    next = await post('/steps/next', { id, results: [{ callId: events[0].callId, content: [{ type: 'text', text: 'Concluded.' }] }], stop: true });
    events = next.body.events as { kind: string }[];
    // The rest, however the polls cut it.
    while (!events.some((event) => event.kind === 'end')) {
      events = [...events, ...((await post('/steps/next', { id, results: [] })).body.events as { kind: string }[])];
    }
    assert.deepEqual(events.map((event) => event.kind), ['limited', 'end']);
    // Once, with the first reset it was told.
    assert.deepEqual(said.filter((line) => line.kind === 'limited'), [{ kind: 'limited', resetsAt: 1797253200 }]);
    // The step is gone once it ended.
    assert.equal((await post('/steps/next', { id, results: [] })).status, 404);
    // At the limit, nothing more is asked of Claude for this job.
    const { body: after } = await post('/steps', { system: 'rules', prompt: 'Step: pay', tools, maxTurns: 5 });
    let rest: { kind: string }[] = [];
    while (!rest.some((event) => event.kind === 'end')) {
      rest = [...rest, ...((await post('/steps/next', { id: after.id, results: [] })).body.events as { kind: string }[])];
    }
    assert.deepEqual(rest.map((event) => event.kind), ['limited', 'end']);
    assert.deepEqual((await post('/answer', { system: 's', prompt: 'p', images: [] })).body, { limited: { resetsAt: 1797253200 } });
    assert.equal(said.filter((line) => line.kind === 'limited').length, 1);
  } finally {
    server.close();
  }
});

test('a step that ran out of turns says so even when the SDK throws on the CLI exiting after it', () => {
  const thrown = new Error('Claude Code returned an error result: Reached maximum number of turns (25)');

  // The result came first: the throw on the CLI's exit does not replace it (TEAM-164).
  assert.equal(endAfterThrow('error_max_turns', thrown, false), 'error_max_turns');
  assert.equal(endAfterThrow('limited', thrown, false), 'limited');
  // No result yet: the throw is how it ended, or the stop when the step was stopped.
  assert.equal(endAfterThrow('ended', thrown, false), 'error: Claude Code returned an error result: Reached maximum number of turns (25)');
  assert.equal(endAfterThrow('ended', thrown, true), 'stopped');
});
