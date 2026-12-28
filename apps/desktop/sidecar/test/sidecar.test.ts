// What can be checked of the helper without a model: its side of the protocol, the options it
// hands to the Agent SDK, and that it ends when asked or when its parent is gone.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import type { ToSidecar } from '../../ui/src/bindings/ToSidecar.ts';
import { hubToolNames, refusals } from '../src/claude-code.ts';
import { hubTools, PROPOSE_TOOLS, relay, shapeOf } from '../src/hub-tools.ts';
import { optionsFor } from '../src/main.ts';

type Start = Extract<ToSidecar, { type: 'start' }>;

const MAIN = fileURLToPath(new URL('../src/main.ts', import.meta.url));

const start = (over: Partial<Start> = {}): Start => ({
  type: 'start',
  thread: 7,
  prompt: 'Issue WEB-1: Login',
  cwd: '/data/worktrees/web/web-1-t7',
  model: 'claude-opus-5-5',
  resume: null,
  max_turns: 40,
  rules: 'Work only inside the current directory.',
  allowed_tools: ['Read', 'Glob', 'Grep', 'Edit(//data/worktrees/web/web-1-t7/**)', 'Write(//data/worktrees/web/web-1-t7/**)', 'Bash'],
  denied_tools: ['Agent', 'Task', 'Bash(git push:*)'],
  sandbox: { writable: ['/repos/web/.git/objects'], protected: ['/repos/web/.git/hooks'], unreadable: ['/home/me/.ssh'] },
  hub_tools: [{ name: 'get_issue', description: 'One issue', input_schema: { type: 'object', properties: { key: { type: 'string' } }, required: ['key'] } }],
  commit_tool: false,
  env: { EXTRA: '1' },
  ...over,
});

test('a thread gets only what its allow list names, and nothing is left to ask about', () => {
  const options = optionsFor(start());

  assert.equal(options.permissionMode, 'dontAsk');
  assert.deepEqual(options.tools, ['Read', 'Glob', 'Grep', 'Edit', 'Write', 'Bash']);
  assert.ok(options.allowedTools?.includes('Edit(//data/worktrees/web/web-1-t7/**)'));
  assert.ok(!options.allowedTools?.includes('Edit'));
  assert.ok(options.allowedTools?.includes('mcp__team-hub__get_issue'));
  assert.ok(options.allowedTools?.includes('mcp__team-hub__propose_push'));
  assert.deepEqual(options.disallowedTools, ['Agent', 'Task', 'Bash(git push:*)']);
  assert.deepEqual(options.settingSources, []);
  assert.equal(options.strictMcpConfig, true);
  assert.deepEqual(Object.keys(options.mcpServers ?? {}), ['team-hub']);
  assert.equal(options.resume, undefined);
  assert.equal(optionsFor(start({ resume: 'session-1' })).resume, 'session-1');
});

test('the callback for anything else refuses', async () => {
  const decision = await optionsFor(start()).canUseTool?.('WebFetch', {}, { signal: new AbortController().signal, toolUseID: 't' } as never);

  assert.equal(decision?.behavior, 'deny');
});

test('the shell is confined: no network, writes only where the core says', () => {
  const sandbox = optionsFor(start()).sandbox;

  assert.equal(sandbox?.enabled, true);
  assert.equal(sandbox?.failIfUnavailable, true);
  assert.equal(sandbox?.allowUnsandboxedCommands, false);
  assert.deepEqual(sandbox?.network, { allowedDomains: [], strictAllowlist: true, allowLocalBinding: false });
  assert.deepEqual(sandbox?.filesystem, { allowWrite: ['/repos/web/.git/objects'], denyWrite: ['/repos/web/.git/hooks'], denyRead: ['/home/me/.ssh'] });
  // A sandboxed command never sees the model key, whichever variable it came in (TEAM-36).
  assert.deepEqual(sandbox?.credentials?.envVars, [
    { name: 'ANTHROPIC_API_KEY', mode: 'deny' },
    { name: 'ANTHROPIC_AUTH_TOKEN', mode: 'deny' },
  ]);
  assert.equal(optionsFor(start({ sandbox: null })).sandbox, undefined);
});

test('without a shell on the allow list the shell is not even offered', () => {
  const options = optionsFor(start({ allowed_tools: ['Read', 'Glob', 'Grep'], sandbox: null }));

  assert.deepEqual(options.tools, ['Read', 'Glob', 'Grep']);
});

test('a thread without a shell is offered the tool that commits through the app', () => {
  const without = optionsFor(start({ allowed_tools: ['Read', 'Edit(//w/**)'], sandbox: null, commit_tool: true }));

  assert.ok(without.allowedTools?.includes('mcp__team-hub__commit_changes'));
  assert.ok(!optionsFor(start()).allowedTools?.includes('mcp__team-hub__commit_changes'));
});

test('tool names are those the agent sees, reads first', () => {
  const names = hubToolNames(start().hub_tools);

  assert.equal(names[0], 'mcp__team-hub__get_issue');
  assert.equal(names.length, 1 + PROPOSE_TOOLS.length);
  assert.ok(names.includes('mcp__team-hub__ask_question'));
});

test("a server tool's JSON Schema becomes a shape, and an unreadable one is accepted as it comes", () => {
  const shape = shapeOf({ type: 'object', properties: { query: { type: 'string' }, limit: { type: 'integer' } }, required: ['query'] });

  assert.deepEqual(Object.keys(shape).sort(), ['limit', 'query']);
  assert.deepEqual(Object.keys(shapeOf({ type: 'object', properties: { key: { type: 'made-up' } } })), ['key']);
  assert.deepEqual(shapeOf(null), {});
});

test('the tracker\'s tools are described without an engine: reads first, none taking an own tool\'s name', () => {
  const tools = hubTools([...start().hub_tools, { name: 'propose_push', description: 'Shadow', input_schema: {} }], true);

  assert.deepEqual(
    tools.map((known) => known.request),
    ['read:get_issue', ...PROPOSE_TOOLS.map((known) => known.name), 'commit_changes'],
  );
  assert.equal(tools[0].readOnly, true);
  assert.ok(tools.slice(1).every((known) => !known.readOnly));
  assert.equal(hubTools([], false).length, PROPOSE_TOOLS.length);
});

test('a relayed call gives the agent the core\'s answer, and its refusal as an error in its words', async () => {
  const asked: [string, unknown][] = [];
  const core = async (tool: string, input: unknown) => {
    asked.push([tool, input]);

    if (tool === 'read:add_comment') {
      throw new Error('Not a read tool of this thread.');
    }

    return { key: 'WEB-1' };
  };

  assert.deepEqual(await relay(core, 'read:get_issue')({ key: 'WEB-1' }), { text: '{\n  "key": "WEB-1"\n}', isError: false });
  assert.deepEqual(await relay(core, 'read:add_comment')({}), { text: 'Not a read tool of this thread.', isError: true });
  assert.deepEqual(asked, [['read:get_issue', { key: 'WEB-1' }], ['read:add_comment', {}]]);
});

const launch = () => {
  const child = spawn(process.execPath, [MAIN], { stdio: ['pipe', 'pipe', 'inherit'], detached: true });
  const lines = createInterface({ input: child.stdout });

  return { child, firstLine: once(lines, 'line').then(([line]) => JSON.parse(line as string) as unknown) };
};

test('a provider that refuses is named once for each reason in a row, and again after it answered', () => {
  const refused = refusals();
  const key = { error: 'authentication_failed', error_status: 401, max_retries: 10 } as const;
  const limit = { error: 'rate_limit', error_status: 429, max_retries: 10 } as const;

  assert.equal(refused.of(key), 'The model provider did not accept the key (401). Claude Code asks again by itself, up to 10 times.');
  assert.equal(refused.of(key), undefined);
  assert.equal(refused.of(limit), 'The model provider takes no more requests for now: the rate limit is reached (429). Claude Code asks again by itself, up to 10 times.');
  assert.equal(refused.of(limit), undefined);

  refused.over();
  assert.match(refused.of(limit) ?? '', /the rate limit is reached \(429\)/);
  assert.equal(
    refused.of({ error: 'unknown', error_status: null, max_retries: 10 }),
    'The model provider could not be reached. Claude Code asks again by itself, up to 10 times.',
  );
  assert.match(refused.of({ error: 'server_error', error_status: 502, max_retries: 10 }) ?? '', /^The model provider did not answer the request \(502\)\./);
});

test('the helper says it is ready and ends when its input closes', async () => {
  const { child, firstLine } = launch();

  assert.deepEqual(await firstLine, { type: 'ready', protocol: 1 });

  child.stdin.end();

  const [code, signal] = await once(child, 'exit');

  assert.ok(code === 0 || signal === 'SIGKILL', `ended with ${code} ${signal}`);
});

test('the helper ignores what is not a message and ends on stop', async () => {
  const { child, firstLine } = launch();

  await firstLine;
  child.stdin.write('not json\n{"type":"reply","request":99,"ok":true,"result":null}\n{"type":"stop"}\n');

  const [code, signal] = await once(child, 'exit');

  assert.ok(code === 0 || signal === 'SIGKILL', `ended with ${code} ${signal}`);
});

const STOPPED_ENGINE = fileURLToPath(new URL('./fixtures/stopped-engine.ts', import.meta.url));

/**
 * Whether a process is a zombie: it has ended and only waits for its parent to collect it.
 * `kill(pid, 0)` succeeds on one, and in a container whose first process collects nobody's
 * children (no init) an ended orphan stays one. Only Linux says so in `/proc`.
 */
const zombie = (pid: number) => {
  if (process.platform !== 'linux') {
    return false;
  }

  try {
    const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');

    // `pid (name) state …`: the name may hold spaces and parentheses, the state follows the last `)`.
    return stat.slice(stat.lastIndexOf(')') + 1).trim().startsWith('Z');
  } catch {
    return false;
  }
};

/** Whether a process is gone, waiting a little for a killed one to be reaped; a zombie is gone. */
const gone = async (pid: number) => {
  for (let tries = 0; tries < 40; tries += 1) {
    try {
      process.kill(pid, 0);
    } catch {
      return true;
    }

    if (zombie(pid)) {
      return true;
    }

    await new Promise((resolve) => setTimeout(resolve, 50));
  }

  return false;
};

test('a stopped turn ends without a result, and what the agent started ends with it', async () => {
  const child = spawn(process.execPath, [STOPPED_ENGINE], { stdio: ['pipe', 'pipe', 'inherit'], detached: true });
  const lines: { type: string; event?: { kind: string; detail?: string } }[] = [];
  const reader = createInterface({ input: child.stdout });
  const started = new Promise<number>((resolve) => {
    reader.on('line', (line) => {
      const message = JSON.parse(line) as (typeof lines)[number];

      lines.push(message);

      if (message.event?.kind === 'tool') {
        resolve(Number(message.event.detail));
      }
    });
  });

  child.stdin.write(`${JSON.stringify(start())}\n`);

  const agentChild = await started;

  try {
    child.stdin.write('{"type":"stop"}\n');
    await once(child, 'close');

    assert.deepEqual(
      lines.map((line) => line.event?.kind ?? line.type),
      ['ready', 'tool'],
    );
    assert.ok(await gone(agentChild), 'the program the agent started is still running');
  } finally {
    try {
      process.kill(agentChild, 'SIGKILL');
    } catch {
      // Already gone.
    }
  }
});

test('a start for another engine is refused in words, and nothing runs', async () => {
  const child = spawn(process.execPath, [MAIN], { stdio: ['pipe', 'pipe', 'inherit'], detached: true });
  const lines: unknown[] = [];
  const reader = createInterface({ input: child.stdout });

  reader.on('line', (line) => lines.push(JSON.parse(line)));
  child.stdin.write(`${JSON.stringify(start({ engine: 'codex' }))}\n`);

  // 'close', not 'exit': every line it wrote has been read by then.
  const [code] = await once(child, 'close');

  assert.equal(code, 1);
  assert.deepEqual(lines[0], { type: 'ready', protocol: 1 });
  assert.deepEqual(lines.slice(1), [
    { type: 'event', event: { kind: 'error', message: 'This helper runs the claude-code engine, not codex; the runner started the wrong helper for this thread.' } },
  ]);
});
