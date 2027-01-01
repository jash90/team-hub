// The Codex helper without Codex: the settings it writes for a thread, the arguments it starts
// `codex exec` with, how Codex's events become the protocol's, the bridge for the tracker's
// tools, and the whole process against a stand-in for the CLI (fixtures/fake-codex.mjs).
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import type { ToSidecar } from '../../ui/src/bindings/ToSidecar.ts';
import {
  argumentsFor,
  callTool,
  checkCodex,
  CODEX_VERSION,
  codexFolder,
  codexEnvironment,
  codexHome,
  configFor,
  FEATURES_OFF,
  gitFolders,
  loopback,
  translator,
  versionIn,
} from '../src/codex.ts';
import { hubTools } from '../src/hub-tools.ts';

type Start = Extract<ToSidecar, { type: 'start' }>;

const MAIN = fileURLToPath(new URL('../src/codex-main.ts', import.meta.url));
const FAKE_CODEX = fileURLToPath(new URL('./fixtures/fake-codex.mjs', import.meta.url));
const KEY = 'sk-proj-TEST-KEY-5c1e';

const start = (over: Partial<Start> = {}): Start => ({
  type: 'start',
  engine: 'codex',
  thread: 7,
  prompt: 'Issue WEB-1: Login. Read @notes.md first.',
  cwd: '/data/worktrees/web/web-1-t7',
  model: 'gpt-5.5',
  resume: null,
  max_turns: 40,
  rules: 'Work only inside the current directory.\nNever push.',
  allowed_tools: ['Read(//data/worktrees/web/web-1-t7/**)', 'Edit(//data/worktrees/web/web-1-t7/**)', 'Write(//data/worktrees/web/web-1-t7/**)', 'Bash'],
  denied_tools: ['Agent', 'Task', 'Bash(git push:*)'],
  sandbox: {
    writable: ['/repos/web/.git/objects', '/repos/web/.git/worktrees/web-1-t7'],
    protected: ['/repos/web/.git/hooks', '/repos/web/.git/objects/info/alternates'],
    unreadable: ['/data/state', '/repos/web/.git/objects/pack', '/repos/web/.git/worktrees/web-1-t7'],
  },
  hub_tools: [{ name: 'get_issue', description: 'One issue', input_schema: { type: 'object', properties: { key: { type: 'string' } }, required: ['key'] } }],
  commit_tool: false,
  env: { GIT_CONFIG_COUNT: '1', GIT_CONFIG_KEY_0: 'core.excludesFile', GIT_CONFIG_VALUE_0: '/data/worktrees/.excludes' },
  ...over,
});

const settings = { bridge: { command: '/usr/bin/node', args: ['/app/codex-bridge.ts'], nonce: 'n0nce', socket: '/tmp/th-codex-1/bridge.sock' }, readable: ['/usr/lib/node_modules/@openai'] };
const tools = (from: Start) => hubTools(from.hub_tools, from.commit_tool);

test('a thread reads only the minimum and its tree, writes only where the core says, and reaches no network', () => {
  const config = configFor(start(), settings, tools(start()), () => true);

  assert.match(config, /^default_permissions = "team-hub-thread"$/m);
  assert.match(config, /^extends = ":workspace"$/m);
  assert.match(config, /^":root" = "deny"$/m);
  assert.match(config, /^":minimal" = "read"$/m);
  assert.match(config, /^":tmpdir" = "deny"$/m);
  assert.match(config, /^"\/repos\/web\/.git\/objects" = "write"$/m);
  // Codex's own program, and the excludes file the core's git settings name, stay readable.
  assert.match(config, /^"\/usr\/lib\/node_modules\/@openai" = "read"$/m);
  assert.match(config, /^"\/data\/worktrees\/.excludes" = "read"$/m);
  // In a writable folder: a protected path is only read, an unreadable one closed, and a path
  // both writable and unreadable is unreadable (the deny wins).
  assert.match(config, /^"\/repos\/web\/.git\/objects\/info\/alternates" = "read"$/m);
  assert.match(config, /^"\/repos\/web\/.git\/objects\/pack" = "deny"$/m);
  assert.match(config, /^"\/repos\/web\/.git\/worktrees\/web-1-t7" = "deny"$/m);
  assert.doesNotMatch(config, /^"\/repos\/web\/.git\/worktrees\/web-1-t7" = "write"$/m);
  // Outside every open folder nothing is named: `:root` closes it already, and naming a path
  // there would make the sandbox build it. A protected path there is not opened for reading.
  assert.doesNotMatch(config, /"\/data\/state"/);
  assert.doesNotMatch(config, /"\/repos\/web\/.git\/hooks"/);
  assert.match(config, /\[permissions\.team-hub-thread\.network\]\nenabled = false/);
});

test('a closed path that is not there is not named, so the sandbox does not make it', () => {
  const config = configFor(start(), settings, tools(start()), (path) => path !== '/repos/web/.git/objects/pack');

  assert.doesNotMatch(config, /objects\/pack/);
});

test('a protected path in a writable folder is read only even before it is there, so it cannot be made', () => {
  const missing = '/repos/web/.git/worktrees/web-1-t7/config.worktree';
  const from = start({ sandbox: { writable: ['/repos/web/.git/worktrees/web-1-t7'], protected: [missing, '/repos/web/.git/hooks'], unreadable: [] } });
  const config = configFor(from, settings, tools(from), (path) => path !== missing);

  assert.match(config, /^"\/repos\/web\/.git\/worktrees\/web-1-t7\/config.worktree" = "read"$/m);
  // Outside every open folder it is still not named.
  assert.doesNotMatch(config, /\.git\/hooks/);
});

test('nothing waits for a person, and nothing reaches past the thread or loads from disk', () => {
  const config = configFor(start(), settings, tools(start()));

  assert.match(config, /^approval_policy = "never"$/m);
  assert.match(config, /^web_search = "disabled"$/m);
  assert.match(config, /^project_doc_max_bytes = 0$/m);
  assert.match(config, /^model = "gpt-5\.5"$/m);
  assert.match(config, /^developer_instructions = "Work only inside the current directory\.\\nNever push\."$/m);

  for (const feature of ['multi_agent', 'multi_agent_v2', 'apps', 'plugins', 'hooks', 'memories']) {
    assert.ok(FEATURES_OFF.includes(feature as never), feature);
    assert.match(config, new RegExp(`^${feature} = false$`, 'm'));
  }

  // The agent's commands see no key and get the start's environment.
  assert.match(config, /^ignore_default_excludes = false$/m);
  assert.match(config, /^set = \{ "GIT_CONFIG_COUNT" = "1", "GIT_CONFIG_KEY_0" = "core.excludesFile", /m);
  assert.doesNotMatch(config, /openai_base_url/);
  assert.match(configFor(start(), { ...settings, baseUrl: 'http://127.0.0.1:9/v1' }, tools(start())), /^openai_base_url = "http:\/\/127\.0\.0\.1:9\/v1"$/m);
  // A run that names no model gets Codex's own default, not another engine's model.
  assert.doesNotMatch(configFor(start({ model: ' ' }), settings, tools(start())), /^model = /m);
});

test("the clone's git folder is opened for reading, with the core's rules inside it", () => {
  const config = configFor(start(), { ...settings, readable: ['/repos/web/.git'] }, tools(start()), () => true);

  assert.match(config, /^"\/repos\/web\/.git" = "read"$/m);
  // Inside it the core's writable parts are written, its closed parts denied, and the hooks,
  // in a folder that is only read, stay read only without a rule of their own.
  assert.match(config, /^"\/repos\/web\/.git\/objects" = "write"$/m);
  assert.match(config, /^"\/repos\/web\/.git\/objects\/pack" = "deny"$/m);
  assert.doesNotMatch(config, /\.git\/hooks/);
});

test('the git folders of a working tree are found, and none outside a repository', () => {
  const outside = mkdtempSync(join(tmpdir(), 'codex-no-git-'));

  try {
    assert.deepEqual(gitFolders(outside), []);
  } finally {
    rmSync(outside, { recursive: true, force: true });
  }

  const repository = mkdtempSync(join(tmpdir(), 'codex-git-'));

  try {
    execFileSync('git', ['init', '-q', repository]);

    const found = gitFolders(repository);

    assert.equal(found.length, 2, String(found));
    assert.ok(found.every((folder) => folder.endsWith('/.git')), String(found));
  } finally {
    rmSync(repository, { recursive: true, force: true });
  }
});

test("the tracker's tools come through the bridge, all of them approved, and nothing else", () => {
  const config = configFor(start(), settings, tools(start()));

  assert.match(config, /^\[mcp_servers\."team-hub"\]$/m);
  assert.match(config, /^command = "\/usr\/bin\/node"$/m);
  assert.match(config, /^args = \["\/app\/codex-bridge\.ts", "\/tmp\/th-codex-1\/bridge\.sock"\]$/m);
  assert.match(config, /^env = \{ TEAM_HUB_BRIDGE_NONCE = "n0nce" \}$/m);
  assert.match(config, /^required = true$/m);
  assert.match(config, /^default_tools_approval_mode = "approve"$/m);
  assert.match(config, /^enabled_tools = \["get_issue", "propose_comment", "propose_status_change", "propose_subtasks", "propose_push", "propose_pull_request", "ask_question"\]$/m);
  assert.match(configFor(start({ commit_tool: true }), settings, tools(start({ commit_tool: true }))), /"ask_question", "commit_changes"\]$/m);
  assert.equal(config.match(/^\[mcp_servers\./gm)?.length, 1);
});

test('a thread without a sandbox gets no settings: Codex is never run unconfined', () => {
  assert.throws(() => configFor(start({ sandbox: null }), settings, tools(start())), /needs a sandbox/);
});

test('a turn starts a new session or resumes the thread’s own, with the prompt on standard input', () => {
  const fresh = argumentsFor(start());
  const resumed = argumentsFor(start({ resume: '01a26044-ceef-7141-89b2-437e4bf5b114' }));

  assert.deepEqual(fresh, ['exec', '--json', '--skip-git-repo-check', '--ignore-rules', '--cd', '/data/worktrees/web/web-1-t7', '-']);
  assert.deepEqual(resumed.slice(-3), ['resume', '01a26044-ceef-7141-89b2-437e4bf5b114', '-']);

  for (const never of ['--trust', '--ignore-user-config', '--dangerously-bypass-approvals-and-sandbox', '--ephemeral']) {
    assert.ok(!fresh.includes(never) && !resumed.includes(never), never);
  }
});

test("Codex's events become the protocol's, and a reconnecting error does not end the turn", () => {
  const events = translator(40);
  const said = [
    { type: 'thread.started', thread_id: 'thread-1' },
    { type: 'turn.started' },
    { type: 'error', message: 'Reconnecting... 2/5 (stream disconnected before completion)' },
    { type: 'item.started', item: { id: 'i1', type: 'command_execution', command: '/bin/bash -lc ls', status: 'in_progress' } },
    { type: 'item.completed', item: { id: 'i1', type: 'command_execution', command: '/bin/bash -lc ls', status: 'completed' } },
    { type: 'item.started', item: { id: 'i2', type: 'mcp_tool_call', server: 'team-hub', tool: 'propose_push', arguments: { note: 'One commit.' } } },
    { type: 'item.completed', item: { id: 'i2', type: 'mcp_tool_call', server: 'team-hub', tool: 'propose_push', arguments: { note: 'One commit.' } } },
    { type: 'item.started', item: { id: 'i3', type: 'file_change', changes: [{ path: 'src/a.ts', kind: 'update' }] } },
    { type: 'item.completed', item: { id: 'i3', type: 'file_change', changes: [{ path: 'src/a.ts', kind: 'update' }] } },
    { type: 'item.completed', item: { id: 'i4', type: 'reasoning', text: 'thinking' } },
    { type: 'item.completed', item: { id: 'i5', type: 'agent_message', text: 'Proposed the push.' } },
    { type: 'turn.completed', usage: { input_tokens: 40, cached_input_tokens: 12, output_tokens: 8, reasoning_output_tokens: 0 } },
    { type: 'item.completed', item: { id: 'i6', type: 'agent_message', text: 'After the end.' } },
  ].flatMap((event) => events.take(event));

  assert.deepEqual(said, [
    { kind: 'session', session_id: 'thread-1' },
    { kind: 'tool', name: 'shell', detail: '/bin/bash -lc ls' },
    { kind: 'tool', name: 'mcp__team-hub__propose_push', detail: '{"note":"One commit."}' },
    { kind: 'tool', name: 'apply_patch', detail: 'src/a.ts' },
    { kind: 'assistant', text: 'Proposed the push.' },
    // Codex's usage is already the session's running total.
    { kind: 'result', ok: true, summary: 'Proposed the push.', cost_usd: null, turns: null, input_tokens: 40, output_tokens: 8 },
  ]);
});

test('a web search Codex makes is said as a tool', () => {
  const events = translator(40);

  assert.deepEqual(events.take({ type: 'item.started', item: { id: 'w1', type: 'web_search', query: 'codex sandbox' } }), [
    { kind: 'tool', name: 'web_search', detail: 'codex sandbox' },
  ]);
});

test('a failed turn ends with its error, and a turn past its limit is ended', () => {
  const failed = translator(40);

  failed.take({ type: 'error', message: 'Reconnecting... 5/5' });
  assert.deepEqual(failed.take({ type: 'turn.failed', error: { message: 'unexpected status 401 Unauthorized' } }), [
    { kind: 'result', ok: false, summary: 'unexpected status 401 Unauthorized', cost_usd: null, turns: null, input_tokens: null, output_tokens: null },
  ]);

  // A failure without words of its own is said with the last error Codex gave, an error
  // item's too.
  const unsaid = translator(40);

  unsaid.take({ type: 'error', message: 'stream disconnected before completion' });
  assert.equal((unsaid.take({ type: 'turn.failed', error: { message: '' } })[0] as { summary: string }).summary, 'stream disconnected before completion');

  const itemised = translator(40);

  assert.deepEqual(itemised.take({ type: 'item.completed', item: { id: 'e1', type: 'error', message: 'Model metadata not found' } }), []);
  assert.equal(itemised.lastError, 'Model metadata not found');
  assert.equal((itemised.take({ type: 'turn.failed' })[0] as { summary: string }).summary, 'Model metadata not found');

  const limited = translator(1);
  const command = (id: string) => ({ type: 'item.completed', item: { id, type: 'command_execution', command: 'ls' } });

  assert.deepEqual(limited.take(command('a')), []);
  assert.equal(limited.take(command('b'))[0]?.kind, 'result');
  assert.ok(limited.ended);
  assert.deepEqual(limited.take({ type: 'turn.completed', usage: {} }), []);
});

test('the Codex CLI must be there, in the version the helper knows', async () => {
  assert.equal(versionIn('codex-cli 0.175.0\n'), '0.175.0');
  assert.equal(codexFolder('/usr/lib/node_modules/@openai/codex/bin/codex.js'), '/usr/lib/node_modules/@openai');
  assert.equal(codexFolder('/usr/local/bin/codex'), '/usr/local/bin');
  await checkCodex(FAKE_CODEX);
  await assert.rejects(checkCodex('/nowhere/codex'), new RegExp(`not installed on this runner.*npm install --global @openai/codex@${CODEX_VERSION.replaceAll('.', '\\.')}`));

  process.env.FAKE_CODEX_VERSION = '0.1.0';

  try {
    await assert.rejects(checkCodex(FAKE_CODEX), new RegExp(`version 0\\.1\\.0, and the helper needs ${CODEX_VERSION.replaceAll('.', '\\.')}`));
  } finally {
    delete process.env.FAKE_CODEX_VERSION;
  }
});

test("a call through the bridge is held to the tool's limits, then relayed under its request name", async () => {
  const relayed: [string, unknown][] = [];
  const callCore = async (tool: string, input: unknown) => {
    relayed.push([tool, input]);

    return 'Recorded as proposal #1.';
  };
  const known = tools(start());

  assert.deepEqual(await callTool(known, callCore, 'propose_push', { note: 'One commit.' }), { text: 'Recorded as proposal #1.', isError: false });
  assert.deepEqual(await callTool(known, callCore, 'get_issue', { key: 'WEB-1' }), { text: 'Recorded as proposal #1.', isError: false });

  const tooShort = await callTool(known, callCore, 'ask_question', { question: 'x' });
  const unknown = await callTool(known, callCore, 'add_comment', { key: 'WEB-1', body: 'x' });

  assert.ok(tooShort.isError && /not valid/.test(tooShort.text), tooShort.text);
  assert.deepEqual(unknown, { text: 'There is no tool called add_comment', isError: true });
  assert.deepEqual(relayed, [
    ['propose_push', { note: 'One commit.' }],
    ['read:get_issue', { key: 'WEB-1' }],
  ]);
});

/** The helper as a runner starts it, against the stand-in CLI; answers every request with `ok`. */
const runHelper = async (from: Start, env: Record<string, string>) => {
  const home = mkdtempSync(join(tmpdir(), 'codex-helper-'));
  const record = join(home, 'record.json');
  const child = spawn(process.execPath, [MAIN, '--codex', env.CODEX ?? FAKE_CODEX], {
    stdio: ['pipe', 'pipe', 'inherit'],
    env: { ...process.env, HOME: home, CODEX_API_KEY: KEY, FAKE_CODEX_RECORD: record, ...env },
  });
  const lines: Record<string, unknown>[] = [];

  child.stdin.write(`${JSON.stringify(from)}\n`);

  for await (const line of createInterface({ input: child.stdout })) {
    const message = JSON.parse(line) as { type: string; request?: number; tool?: string };

    lines.push(message);

    if (message.type === 'request') {
      child.stdin.write(`${JSON.stringify({ type: 'reply', request: message.request, ok: true, result: `Recorded ${message.tool}.` })}\n`);
    }
  }

  return { home, lines, record: existsSync(record) ? JSON.parse(readFileSync(record, 'utf8')) : undefined };
};

test('a turn runs codex exec in its own Codex home with the key, and relays a tool call to the core', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));
  const before = new Set(readdirSync(tmpdir()).filter((name) => name.startsWith('th-codex-')));
  const events = [
    { type: 'thread.started', thread_id: 'session-1' },
    { call: 'propose_push', arguments: { note: 'One commit.' } },
    { type: 'turn.completed', usage: { input_tokens: 5, output_tokens: 2 } },
  ];
  const { home, lines, record } = await runHelper(start({ cwd }), { FAKE_CODEX_EVENTS: events.map((event) => JSON.stringify(event)).join('\n') });

  try {
    assert.equal(lines[0]?.type, 'ready');
    assert.deepEqual(lines[1], { type: 'event', event: { kind: 'session', session_id: 'session-1' } });
    assert.deepEqual(lines[2], { type: 'request', request: 1, tool: 'propose_push', input: { note: 'One commit.' } });

    const told = JSON.parse((lines[3] as { event: { text: string } }).event.text);

    assert.ok(told.listed.includes('get_issue') && told.listed.includes('propose_push'), told.listed);
    assert.deepEqual(told.called, { content: [{ type: 'text', text: 'Recorded propose_push.' }], isError: false });
    assert.deepEqual((lines.at(-1) as { event: unknown }).event, {
      kind: 'result',
      ok: true,
      summary: lines[3] && (lines[3] as { event: { text: string } }).event.text,
      cost_usd: null,
      turns: null,
      input_tokens: 5,
      output_tokens: 2,
    });

    // Codex got the key in its environment, and nowhere on disk.
    assert.equal(record.key, KEY);
    assert.equal(record.home, codexHome(7, home));
    assert.equal(realpathSync(record.cwd), realpathSync(cwd));
    assert.ok(!record.config.includes(KEY));
    // The prompt came on standard input, with its @mention broken.
    assert.ok(record.prompt.startsWith('Issue WEB-1') && !record.prompt.includes('@notes.md'), record.prompt);
    assert.deepEqual(record.args.slice(-1), ['-']);
    // The bridge's socket folder is gone with the turn.
    assert.deepEqual(readdirSync(tmpdir()).filter((name) => name.startsWith('th-codex-') && !before.has(name)), []);
  } finally {
    rmSync(home, { recursive: true, force: true });
    rmSync(cwd, { recursive: true, force: true });
  }
});

test('a turn on the person’s own Codex sign-in runs in the home the core gave it, with no key and nothing that would outrank or redirect the sign-in', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));
  const given = mkdtempSync(join(tmpdir(), 'codex-sign-in-'));
  const signIn = JSON.stringify({ tokens: { access_token: 'chatgpt-access-0001', refresh_token: 'chatgpt-refresh-0001', account_id: 'acct-1' } });

  writeFileSync(join(given, 'auth.json'), signIn, { mode: 0o600 });

  const turn = JSON.stringify({ type: 'turn.completed', usage: { input_tokens: 3, output_tokens: 1 } });
  const { home, lines, record } = await runHelper(start({ cwd, engine: 'codex-login' }), {
    FAKE_CODEX_EVENTS: turn,
    TEAM_HUB_CODEX_HOME: given,
    // All of these are the person's environment: none may reach Codex on a sign-in.
    CODEX_API_KEY: KEY,
    CODEX_ACCESS_TOKEN: 'person-access-token',
    OPENAI_API_KEY: 'sk-person',
    OPENAI_BASE_URL: 'https://proxy.example/v1',
    TEAM_HUB_CODEX_SIGN_IN_BASE_URL: 'https://elsewhere.example/v1',
  });

  try {
    assert.equal((lines.at(-1) as { event: { kind: string; ok: boolean } }).event.ok, true, JSON.stringify(lines.at(-1)));
    assert.equal(record.home, given, 'the thread’s home the core made, not one in the helper’s home');
    assert.equal(record.key, null, 'an OpenAI key would be used ahead of the sign-in');
    assert.deepEqual(record.seen, { CODEX_ACCESS_TOKEN: null, OPENAI_API_KEY: null, OPENAI_BASE_URL: null, TEAM_HUB_CODEX_HOME: null, TEAM_HUB_CODEX_SIGN_IN_BASE_URL: null });
    // The sign-in stays in the file, and the thread's settings send it nowhere but OpenAI's own address.
    assert.match(record.config, /^cli_auth_credentials_store = "file"$/m);
    assert.doesNotMatch(record.config, /openai_base_url/);
    assert.doesNotMatch(record.config, /enable_request_compression/, 'Codex talks to its own backend as it always does');
    assert.doesNotMatch(record.config, /chatgpt-(access|refresh)/);
    // The helper leaves the sign-in where it is: the core hands it back and wipes it after the turn.
    assert.deepEqual(record.files, ['auth.json', 'config.toml']);
    assert.equal(readFileSync(join(given, 'auth.json'), 'utf8'), signIn);
    assert.equal(statSync(join(given, 'config.toml')).mode & 0o777, 0o600);
    assert.ok(!existsSync(codexHome(7, home)), 'no Codex home of its own in the helper’s home');
  } finally {
    for (const folder of [home, cwd, given]) {
      rmSync(folder, { recursive: true, force: true });
    }
  }
});

test('a sign-in thread whose home holds no sign-in, or that was given no home, fails in plain words and never starts Codex', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));
  const given = mkdtempSync(join(tmpdir(), 'codex-sign-in-'));
  const { home, lines, record } = await runHelper(start({ cwd, engine: 'codex-login' }), { TEAM_HUB_CODEX_HOME: given, CODEX_API_KEY: '' });
  // With a key in the environment all the same: a thread on the sign-in never falls back to a key.
  const keyed = await runHelper(start({ cwd, engine: 'codex-login' }), {});

  try {
    assert.match((lines.at(-1) as { event: { message: string } }).event.message, /runs on your own Codex sign-in, and it was given none/);
    assert.equal(record, undefined);
    assert.match((keyed.lines.at(-1) as { event: { message: string } }).event.message, /the runner gave it none \(TEAM_HUB_CODEX_HOME is not set\)/);
    assert.equal(keyed.record, undefined);
    rmSync(keyed.home, { recursive: true, force: true });
  } finally {
    for (const folder of [home, cwd, given]) {
      rmSync(folder, { recursive: true, force: true });
    }
  }
});

test('a sign-in thread’s model address is this machine’s or none, and its environment loses only what outranks the sign-in', () => {
  assert.equal(loopback('http://127.0.0.1:4100/v1'), 'http://127.0.0.1:4100/v1');
  assert.equal(loopback('http://localhost:9/v1'), 'http://localhost:9/v1');

  for (const elsewhere of ['https://api.openai.com/v1', 'http://localhost@evil.example/', 'http://127.0.0.1.evil.example/', 'http://user:pass@127.0.0.1/', 'ftp://127.0.0.1/', ' ', undefined]) {
    assert.equal(loopback(elsewhere), undefined, String(elsewhere));
  }

  // Pointed at a model on this machine (the security suite's), the sign-in's requests are sent as
  // plain JSON: the stand-in is not Codex's backend, which takes them compressed.
  const local = configFor(start(), { ...settings, baseUrl: 'http://127.0.0.1:4100/v1', signIn: true }, tools(start()));

  assert.match(local, /^openai_base_url = "http:\/\/127\.0\.0\.1:4100\/v1"$/m);
  assert.match(local, /^enable_request_compression = false$/m);
  assert.doesNotMatch(configFor(start(), { ...settings, baseUrl: 'http://127.0.0.1:4100/v1' }, tools(start())), /enable_request_compression/);

  const env = {
    PATH: '/bin',
    CODEX_API_KEY: 'k',
    CODEX_ACCESS_TOKEN: 't',
    OPENAI_API_KEY: 'o',
    OPENAI_BASE_URL: 'u',
    CODEX_REFRESH_TOKEN_URL_OVERRIDE: 'https://elsewhere.example/oauth/token',
    CODEX_REVOKE_TOKEN_URL_OVERRIDE: 'https://elsewhere.example/oauth/revoke',
    CODEX_APP_SERVER_LOGIN_CLIENT_ID: 'another-client',
    TEAM_HUB_CODEX_HOME: '/h',
  };

  assert.deepEqual(codexEnvironment('/thread', true, env), { PATH: '/bin', CODEX_HOME: '/thread' });
  // With a key, as before: the key stays, it is what Codex works with.
  assert.equal(codexEnvironment('/thread', false, env).CODEX_API_KEY, 'k');
});

test('a resumed turn continues the thread’s session', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));
  const turn = JSON.stringify({ type: 'turn.completed', usage: { input_tokens: 30, output_tokens: 6 } });
  const resumed = await runHelper(start({ cwd, resume: 'session-1' }), { FAKE_CODEX_EVENTS: turn });

  try {
    assert.deepEqual(resumed.record.args.slice(-3), ['resume', 'session-1', '-']);
    assert.deepEqual((resumed.lines.at(-1) as { event: unknown }).event, {
      kind: 'result',
      ok: true,
      summary: 'Done.',
      cost_usd: null,
      turns: null,
      input_tokens: 30,
      output_tokens: 6,
    });
  } finally {
    rmSync(resumed.home, { recursive: true, force: true });
    rmSync(cwd, { recursive: true, force: true });
  }
});

test('a turn fails in plain words without a sandbox, without the CLI, and when Codex ends without a result', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));
  const lastError = async (from: Start, env: Record<string, string>) => {
    const { home, lines, record } = await runHelper(from, env);

    rmSync(home, { recursive: true, force: true });

    return { said: (lines.at(-1) as { event: { kind: string; message: string } }).event, ran: record !== undefined };
  };

  try {
    const unconfined = await lastError(start({ cwd, sandbox: null }), {});
    const missing = await lastError(start({ cwd }), { CODEX: '/nowhere/codex' });
    const silent = await lastError(start({ cwd }), { FAKE_CODEX_EVENTS: JSON.stringify({ type: 'error', message: 'unexpected status 401' }), FAKE_CODEX_EXIT: '1' });
    const keyless = await lastError(start({ cwd }), { CODEX_API_KEY: '' });

    assert.equal(unconfined.said.kind, 'error');
    assert.match(unconfined.said.message, /has none/);
    assert.ok(!unconfined.ran, 'Codex must not run without a sandbox');
    assert.match(missing.said.message, /not installed on this runner/);
    assert.ok(!missing.ran);
    assert.match(silent.said.message, /ended without finishing the turn \(exit code 1\): unexpected status 401/);
    assert.match(keyless.said.message, /no OpenAI key: the helper reads it from CODEX_API_KEY/);
    assert.ok(!keyless.ran);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});

/** What the helper ended with, the `th-codex-*` folders it left, and how long it took. */
const ending = async (from: Start, env: Record<string, string>) => {
  const before = new Set(readdirSync(tmpdir()).filter((name) => name.startsWith('th-codex-')));
  const began = Date.now();
  const { home, lines, record } = await runHelper(from, env);
  const took = Date.now() - began;

  rmSync(home, { recursive: true, force: true });

  return {
    said: (lines.at(-1) as { event: { kind: string; message?: string; ok?: boolean } }).event,
    ran: record !== undefined,
    took,
    left: readdirSync(tmpdir()).filter((name) => name.startsWith('th-codex-') && !before.has(name)),
  };
};

test('a Codex that dies says why: the cause of a panic, and the signal that killed it', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));

  try {
    const panicked = await ending(start({ cwd }), {
      FAKE_CODEX_STDERR: ["thread 'main' panicked at core/src/codex.rs:12:5:", 'no turn context', 'note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace'].join('\n'),
      FAKE_CODEX_EXIT: '101',
    });
    const killed = await ending(start({ cwd }), { FAKE_CODEX_SIGNAL: 'SIGKILL' });

    assert.equal(panicked.said.kind, 'error');
    assert.match(panicked.said.message ?? '', /\(exit code 101\): thread 'main' panicked at core\/src\/codex\.rs:12:5:\nno turn context$/);
    assert.match(killed.said.message ?? '', /\(killed by SIGKILL\): it said nothing$/);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});

test('a Codex that cannot be started is said as an error, and the bridge folder is gone', async () => {
  const cwd = join(tmpdir(), `codex-no-tree-${process.pid}`);
  const failed = await ending(start({ cwd }), {});

  assert.equal(failed.said.kind, 'error');
  assert.match(failed.said.message ?? '', new RegExp(`Codex could not be started in ${cwd.replaceAll('.', '\\.')} .*ENOENT`));
  assert.deepEqual(failed.left, []);
});

test('a failed turn stops Codex: the helper does not wait for it to end by itself', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));

  try {
    const failed = await ending(start({ cwd }), {
      FAKE_CODEX_EVENTS: JSON.stringify({ type: 'turn.failed', error: { message: 'unexpected status 401 Unauthorized' } }),
      FAKE_CODEX_HANG_MS: '30000',
    });

    assert.deepEqual(failed.said, { kind: 'result', ok: false, summary: 'unexpected status 401 Unauthorized', cost_usd: null, turns: null, input_tokens: null, output_tokens: null });
    assert.ok(failed.took < 10_000, `the helper took ${failed.took} ms`);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});

test('a stop while the CLI is checked never starts Codex', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));
  const home = mkdtempSync(join(tmpdir(), 'codex-helper-'));
  const record = join(home, 'record.json');
  const before = new Set(readdirSync(tmpdir()).filter((name) => name.startsWith('th-codex-')));
  // Shorter than the grace a stopped helper has before its group is ended, so Codex would be
  // started if the stop were missed.
  const child = spawn(process.execPath, [MAIN, '--codex', FAKE_CODEX], {
    stdio: ['pipe', 'pipe', 'inherit'],
    env: { ...process.env, HOME: home, CODEX_API_KEY: KEY, FAKE_CODEX_RECORD: record, FAKE_CODEX_VERSION_DELAY_MS: '500' },
  });

  try {
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();

    assert.equal(JSON.parse((await lines.next()).value).type, 'ready');
    child.stdin.write(`${JSON.stringify(start({ cwd }))}\n`);
    await new Promise((resolve) => setTimeout(resolve, 100));
    child.stdin.write(`${JSON.stringify({ type: 'stop' })}\n`);

    for (let next = await lines.next(); !next.done; next = await lines.next()) {
      assert.notEqual(JSON.parse(next.value).event?.kind, 'result');
    }

    // Long enough for a Codex started anyway to write down that it ran.
    await new Promise((resolve) => setTimeout(resolve, 1000));
    assert.ok(!existsSync(record), 'Codex ran after the stop');
    assert.deepEqual(readdirSync(tmpdir()).filter((name) => name.startsWith('th-codex-') && !before.has(name)), []);
  } finally {
    child.kill('SIGKILL');
    rmSync(home, { recursive: true, force: true });
    rmSync(cwd, { recursive: true, force: true });
  }
});

test('a stop while Codex works ends Codex', async () => {
  const cwd = mkdtempSync(join(tmpdir(), 'codex-tree-'));
  const home = mkdtempSync(join(tmpdir(), 'codex-helper-'));
  const record = join(home, 'record.json');
  const child = spawn(process.execPath, [MAIN, '--codex', FAKE_CODEX], {
    stdio: ['pipe', 'pipe', 'inherit'],
    env: { ...process.env, HOME: home, CODEX_API_KEY: KEY, FAKE_CODEX_RECORD: record, FAKE_CODEX_HANG_MS: '30000' },
  });
  const alive = (pid: number) => {
    try {
      process.kill(pid, 0);

      return true;
    } catch {
      return false;
    }
  };
  let pid: number | undefined;

  try {
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();

    assert.equal(JSON.parse((await lines.next()).value).type, 'ready');
    child.stdin.write(`${JSON.stringify(start({ cwd }))}\n`);

    for (let waited = 0; !existsSync(record) && waited < 5000; waited += 50) {
      await new Promise((resolve) => setTimeout(resolve, 50));
    }

    pid = JSON.parse(readFileSync(record, 'utf8')).pid as number;
    child.stdin.write(`${JSON.stringify({ type: 'stop' })}\n`);

    while (!(await lines.next()).done) {
      // The helper says nothing that ends the turn after a stop, and then ends.
    }

    // The helper is gone; this helper is no group leader here, so only its own SIGTERM can
    // have ended Codex.
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert.ok(!alive(pid), 'Codex still runs after the thread was stopped');
  } finally {
    child.kill('SIGKILL');

    if (pid !== undefined && alive(pid)) {
      process.kill(pid, 'SIGKILL');
    }

    rmSync(home, { recursive: true, force: true });
    rmSync(cwd, { recursive: true, force: true });
  }
});
