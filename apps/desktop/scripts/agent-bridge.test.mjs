// `node --test apps/desktop/scripts/agent-bridge.test.mjs`: the command line of the agent bridge
// (TEAM-121) against a stand-in for the app.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { UsageError, body, bridgeFile, failure, parse, send } from './agent-bridge.mjs';

const script = fileURLToPath(new URL('./agent-bridge.mjs', import.meta.url));

test('the file is where the app keeps its state, on every system', () => {
  assert.equal(bridgeFile({}, 'darwin', '/Users/me'), '/Users/me/Library/Application Support/team-hub-desktop/state/agent-bridge.json');
  assert.equal(bridgeFile({}, 'linux', '/home/me'), '/home/me/.local/share/team-hub-desktop/state/agent-bridge.json');
  assert.equal(bridgeFile({ XDG_DATA_HOME: '/data' }, 'linux', '/home/me'), '/data/team-hub-desktop/state/agent-bridge.json');
  assert.equal(bridgeFile({ APPDATA: '/roaming' }, 'win32', '/home/me'), join('/roaming', 'team-hub-desktop', 'state', 'agent-bridge.json'));
  assert.equal(bridgeFile({ TEAM_HUB_DESKTOP_DIR: '/tmp/hub' }, 'darwin', '/Users/me'), '/tmp/hub/state/agent-bridge.json');
  assert.equal(bridgeFile({ TEAM_HUB_AGENT_BRIDGE_FILE: '/x.json', TEAM_HUB_DESKTOP_DIR: '/tmp/hub' }, 'linux', '/h'), '/x.json');
});

test('each command becomes the request the bridge reads', () => {
  const request = (...argv) => parse(argv, { TEAM_HUB_AGENT_BRIDGE_FILE: '/b.json' }).request;

  assert.deepEqual(request('status'), { op: 'status' });
  assert.deepEqual(request('click', 'Settings'), { op: 'click', target: 'Settings' });
  assert.deepEqual(request('fill', 'Server', 'https://hub.example.com'), { op: 'fill', target: 'Server', value: 'https://hub.example.com' });
  assert.deepEqual(request('wait', 'Saved', '--timeout', '500'), { op: 'wait', text: 'Saved', timeoutMs: 500 });
  assert.deepEqual(request('hub', 'status'), { op: 'hub', command: 'status' });
  assert.deepEqual(request('hub', 'map_repo', '{"projectKey":"WEB","path":"/p","githubRepo":null}'), {
    op: 'hub',
    command: 'map_repo',
    args: { projectKey: 'WEB', path: '/p', githubRepo: null },
  });
  assert.deepEqual(request('invoke', 'update_check'), { op: 'invoke', command: 'update_check' });
  assert.deepEqual(request('settings'), { op: 'settings' });
  assert.deepEqual(request('settings', '{"repositoriesFolder":"/p"}'), { op: 'settings', changes: { repositoriesFolder: '/p' } });
  assert.deepEqual(request('eval', 'document.title'), { op: 'eval', script: 'return (document.title);' });
  assert.equal(parse(['status', '--file', '/other.json'], {}).file, '/other.json');
});

test('a script with statements runs as it is, an expression is returned', () => {
  assert.equal(body('document.title'), 'return (document.title);');
  assert.equal(body('return 1'), 'return 1');
  assert.equal(body('const a = 1; return a'), 'const a = 1; return a');
  assert.equal(body('await fetch(1)\nawait fetch(2)'), 'await fetch(1)\nawait fetch(2)');
});

test('what cannot be sent is said before anything is sent', () => {
  for (const argv of [[], ['nope'], ['click'], ['fill', 'Server'], ['hub', 'save_settings', '{not json'], ['wait', 'x', '--timeout', 'soon']]) {
    assert.throws(() => parse(argv, {}), UsageError, argv.join(' '));
  }
});

/** A stand-in for the app: answers each line it is sent by what `answer` makes of it. */
async function bridge(answer) {
  const seen = [];
  const server = createServer((socket) => {
    socket.setEncoding('utf8');
    socket.on('data', (line) => {
      const request = JSON.parse(line);

      seen.push(request);
      socket.write(`${JSON.stringify(answer(request))}\n`);
    });
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));

  return { port: server.address().port, seen, close: () => server.close() };
}

test('a request goes with the token, and the value or the error comes back', async () => {
  const app = await bridge((request) =>
    request.token !== 'secret' ? { ok: false, error: 'Wrong or missing token' } : request.target === 'Nothing' ? { ok: false, error: 'Nothing visible says "Nothing".' } : { ok: true, value: { clicked: request.target } },
  );

  try {
    assert.deepEqual(await send({ op: 'click', target: 'Settings' }, { port: app.port, token: 'secret' }), { clicked: 'Settings' });
    assert.deepEqual(app.seen[0], { token: 'secret', op: 'click', target: 'Settings' });
    await assert.rejects(send({ op: 'click', target: 'Nothing' }, { port: app.port, token: 'secret' }), /Nothing visible/);
    await assert.rejects(send({ op: 'status' }, { port: app.port, token: 'guess' }), /token/);
  } finally {
    app.close();
  }
});

test('the command line reads the file, prints the answer, and says when no app is there', async () => {
  const folder = mkdtempSync(join(tmpdir(), 'agent-bridge-'));
  const file = join(folder, 'agent-bridge.json');
  const app = await bridge(() => ({ ok: true, value: { app: 'team-hub-desktop', debug: true } }));

  try {
    writeFileSync(file, JSON.stringify({ host: '127.0.0.1', port: app.port, token: 'secret', pid: 1 }));

    // spawnSync would block the stand-in's own event loop, so the child runs asynchronously.
    const child = spawn(process.execPath, [script, 'status', '--file', file]);
    let output = '';

    child.stdout.on('data', (chunk) => (output += chunk));

    const code = await new Promise((resolve) => child.on('close', resolve));

    assert.equal(code, 0);
    assert.deepEqual(JSON.parse(output), { app: 'team-hub-desktop', debug: true });
  } finally {
    app.close();
  }

  const missing = spawnSync(process.execPath, [script, 'status', '--file', join(folder, 'none.json')], { encoding: 'utf8' });

  assert.equal(missing.status, 2);
  assert.match(missing.stderr, /npm run tauri:agent/);

  // A port nobody listens on: the app is gone, or a sandbox gave the command its own loopback.
  const probe = createServer();

  await new Promise((resolve) => probe.listen(0, '127.0.0.1', resolve));

  const port = probe.address().port;

  await new Promise((resolve) => probe.close(resolve));
  writeFileSync(file, JSON.stringify({ host: '127.0.0.1', port, token: 'secret', pid: 1 }));

  const refused = spawnSync(process.execPath, [script, 'status', '--file', file], { encoding: 'utf8' });

  assert.equal(refused.status, 2);
  assert.match(refused.stderr, /npm run tauri:agent/);
  assert.match(refused.stderr, /sandbox/);

  rmSync(folder, { recursive: true, force: true });
});

test('a connection an agent sandbox does not allow is said to be the sandbox, other errors as they are', () => {
  const bridge = { host: '127.0.0.1', port: 4466, pid: 7 };
  const error = (code, message = `connect ${code} 127.0.0.1:4466`) => Object.assign(new Error(message), { code });

  for (const code of ['EPERM', 'EACCES']) {
    const { code: exit, message } = failure(error(code), bridge, '/b.json');

    assert.equal(exit, 2);
    assert.match(message, /127\.0\.0\.1:4466/);
    assert.match(message, /sandbox/);
    assert.match(message, /README/);
  }

  const refused = failure(error('ECONNREFUSED'), bridge, '/b.json');

  assert.equal(refused.code, 2);
  assert.match(refused.message, /pid 7/);
  assert.match(refused.message, /sandbox/);

  assert.deepEqual(failure(error(undefined, 'Wrong or missing token'), bridge, '/b.json'), { code: 1, message: 'Wrong or missing token' });
});
