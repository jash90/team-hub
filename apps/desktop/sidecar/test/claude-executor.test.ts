// The job's Claude executor (`core/src/claude_executor.mjs`, written beside a job's config) against a
// stand-in for the desktop app's helper: how a step that ends without complete_step is reported.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { test } from 'node:test';

type StepResult = { status: string; errorCode?: string; summary?: string };
type Executor = { runStep: (ctx: unknown) => Promise<StepResult> };
type ExecutorModule = { createClaudeExecutor: (options: Record<string, unknown>) => Executor };

// Plain JavaScript with no types of its own: imported by a computed path, so the check takes it as is.
const EXECUTOR = '../../core/src/claude_executor.mjs';
const { createClaudeExecutor } = (await import(EXECUTOR)) as ExecutorModule;

/** A helper whose step streams one model call and one text, then ends as `subtype`. */
async function helperEndingAs(subtype: string) {
  const asked: { path: string; body: Record<string, unknown> }[] = [];
  const server = createServer((request, response) => {
    let body = '';

    request.on('data', (chunk) => (body += chunk));
    request.on('end', () => {
      asked.push({ path: request.url ?? '', body: JSON.parse(body || '{}') });

      const answer =
        request.url === '/steps'
          ? { id: 'step-1' }
          : request.url === '/steps/next'
            ? {
                events: [
                  { kind: 'model', modelId: 'claude-sonnet-5-5', inputTokens: 10, outputTokens: 5 },
                  { kind: 'text', text: 'Now I reload the page to check the filters stay.' },
                  { kind: 'end', subtype },
                ],
              }
            : {};

      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify(answer));
    });
  });

  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));

  const { port } = server.address() as AddressInfo;

  return { bridge: `http://127.0.0.1:${port}|token`, asked, close: () => new Promise((resolve) => server.close(resolve)) };
}

/** `e2e/agent` as far as a step needs it: no verdict is ever given. */
const agent = {
  BASE_RULES: 'rules',
  VERDICT_RULES: 'verdict',
  redactSecrets: (text: string) => text,
  createVerdictTool: () => ({ tool: { description: 'verdict' }, concluded: () => false, verdict: () => undefined }),
  createProjectTools: () => ({}),
  createGrammarTools: () => ({ observe: { description: 'observe', execute: async () => 'The first screen' } }),
};

async function stepEndingAs(subtype: string) {
  const helper = await helperEndingAs(subtype);

  try {
    const executor = createClaudeExecutor({ agent, bridge: helper.bridge, appUrl: 'https://app.example.test/', model: 'claude-sonnet-5-5', system: '', tools: {} });
    const result = await executor.runStep({
      step: { kind: 'act', instruction: 'Filter the list and reload' },
      budgets: { maxModelCalls: 25, recordModelCall: () => undefined },
      signal: new AbortController().signal,
    });

    return { result, asked: helper.asked };
  } finally {
    await helper.close();
  }
}

test('a step cut off by its budget of model calls says the budget ran out', async () => {
  const { result, asked } = await stepEndingAs('error_max_turns');

  // The helper was given the step's budget as Claude's turns.
  assert.equal(asked.find((call) => call.path === '/steps')?.body.maxTurns, 25);
  assert.equal(result.status, 'failed');
  assert.equal(result.errorCode, 'STEP_BUDGET_EXHAUSTED');
  assert.equal(result.summary, 'Claude used all 25 model calls of the step without complete_step: Now I reload the page to check the filters stay.');
});

test('a step Claude ended by itself without a verdict says it has no conclusion', async () => {
  const { result } = await stepEndingAs('success');

  assert.equal(result.status, 'failed');
  assert.equal(result.errorCode, 'STEP_NO_CONCLUSION');
  assert.equal(result.summary, 'Claude ended its turn without complete_step: Now I reload the page to check the filters stay.');
});
