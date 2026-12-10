#!/usr/bin/env node
// A stand-in for the Codex CLI, for the Codex helper's tests: it answers `--version`, and for
// `exec` it writes down what it was started with (arguments, the Codex home's settings and files,
// the prompt, whether it was given the key and which other credentials it saw) to FAKE_CODEX_RECORD, then prints the JSON lines of
// FAKE_CODEX_EVENTS (one event per line; `{"call": …}` lines call a tool of the tracker
// through the bridge the settings name, the way Codex would, and print its answer as a
// message). It says it is the version the helper pins (CODEX_VERSION), or the one
// FAKE_CODEX_VERSION names; FAKE_CODEX_VERSION_DELAY_MS makes it take that long to say it.
// After the events it prints FAKE_CODEX_STDERR on its standard error, waits FAKE_CODEX_HANG_MS,
// and ends with FAKE_CODEX_EXIT, or is killed by the signal FAKE_CODEX_SIGNAL names.
import { spawn } from 'node:child_process';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

import { CODEX_VERSION } from '../../src/codex.ts';

const args = process.argv.slice(2);

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (args[0] === '--version') {
  await sleep(Number(process.env.FAKE_CODEX_VERSION_DELAY_MS ?? 0));
  process.stdout.write(`codex-cli ${process.env.FAKE_CODEX_VERSION ?? CODEX_VERSION}\n`);
  process.exit(0);
}

const home = process.env.CODEX_HOME;
const config = readFileSync(join(home, 'config.toml'), 'utf8');
let prompt = '';

for await (const chunk of process.stdin) {
  prompt += chunk;
}

writeFileSync(
  process.env.FAKE_CODEX_RECORD,
  JSON.stringify({
    args,
    home,
    config,
    prompt,
    key: process.env.CODEX_API_KEY ?? null,
    cwd: process.cwd(),
    pid: process.pid,
    // What a thread on the person's own sign-in must not be given, and what its home holds.
    seen: Object.fromEntries(
      ['CODEX_ACCESS_TOKEN', 'OPENAI_API_KEY', 'OPENAI_BASE_URL', 'TEAM_HUB_CODEX_HOME', 'TEAM_HUB_CODEX_SIGN_IN_BASE_URL'].map((name) => [name, process.env[name] ?? null]),
    ),
    files: readdirSync(home).sort(),
  }),
);

/** The bridge, started the way Codex starts an MCP server from the settings. */
const bridge = () => {
  const section = config.split('[mcp_servers."team-hub"]')[1];
  const command = JSON.parse(/^command = (.*)$/m.exec(section)[1]);
  const bridgeArgs = JSON.parse(/^args = (.*)$/m.exec(section)[1]);
  const nonce = JSON.parse(/TEAM_HUB_BRIDGE_NONCE = ("[^"]*")/.exec(section)[1]);
  const child = spawn(command, bridgeArgs, { env: { ...process.env, TEAM_HUB_BRIDGE_NONCE: nonce }, stdio: ['pipe', 'pipe', 'inherit'] });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let id = 0;

  return {
    async ask(method, params) {
      id += 1;
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);

      return JSON.parse((await lines.next()).value);
    },
    end: () => child.kill(),
  };
};

let mcp;

for (const line of (process.env.FAKE_CODEX_EVENTS ?? '').split('\n').filter((line) => line.trim())) {
  const event = JSON.parse(line);

  if (event.call) {
    mcp ??= bridge();
    await mcp.ask('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'fake-codex', version: '0' } });

    const listed = await mcp.ask('tools/list', {});
    const called = await mcp.ask('tools/call', { name: event.call, arguments: event.arguments ?? {} });
    const text = JSON.stringify({ listed: listed.result.tools.map((tool) => tool.name), called: called.result });

    process.stdout.write(`${JSON.stringify({ type: 'item.completed', item: { id: 'call', type: 'agent_message', text } })}\n`);
    continue;
  }

  process.stdout.write(`${JSON.stringify(event)}\n`);
}

mcp?.end();

if (process.env.FAKE_CODEX_STDERR) {
  process.stderr.write(`${process.env.FAKE_CODEX_STDERR}\n`);
}

await sleep(Number(process.env.FAKE_CODEX_HANG_MS ?? 0));

if (process.env.FAKE_CODEX_SIGNAL) {
  process.kill(process.pid, process.env.FAKE_CODEX_SIGNAL);
}

process.exit(Number(process.env.FAKE_CODEX_EXIT ?? 0));
