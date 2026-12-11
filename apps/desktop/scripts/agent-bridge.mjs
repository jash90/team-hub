#!/usr/bin/env node
// Drives a debug build of the desktop app started with `npm run tauri:agent` (TEAM-121), for
// Claude Code, Codex, or anyone at a terminal: `npm run -s agent -- click Settings`.
// It reads the bridge's port and token from agent-bridge.json in the app's state folder and
// sends one request (src-tauri/src/agent_bridge.rs). The answer is printed as JSON.
import { readFileSync } from 'node:fs';
import { connect } from 'node:net';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

export const USAGE = `Drives a debug build of TeamHub started with \`npm run tauri:agent\`.

  npm run -s agent -- <command> [arguments] [--timeout <ms>] [--file <agent-bridge.json>]

  status                       which app answers
  show                         brings the window to the front (a window behind others does not scroll)
  snapshot                     the tabs, headings, buttons, fields and text the interface shows
  click <text | css:selector>  clicks the button, tab, link or check box that says <text>
  fill <field> <value>         types into the field with that label, placeholder or name;
                               picks an option of a list; true/false ticks a check box
  wait <text>                  waits until the interface shows <text>
  hub <command> [json]         a command of the core, as the interface calls it:
                               hub status, hub map_repo '{"projectKey":"WEB","path":"/p","githubRepo":null}'
  invoke <command> [json]      a command of the window: invoke update_check, invoke web_open '{"path":"/issue/WEB-1"}'
  settings [json]              the settings; with json, those changes saved first:
                               settings '{"repositoriesFolder":"/Users/me/Projects"}'
  eval <script>                the body of an async function run in the interface (an expression is returned)

The bridge's file: --file, else TEAM_HUB_AGENT_BRIDGE_FILE, else state/agent-bridge.json in
TEAM_HUB_DESKTOP_DIR or the app's data folder.`;

export class UsageError extends Error {}

/** Where the running app wrote its port and token, as the app finds its data folder. */
export function bridgeFile(env = process.env, platform = process.platform, home = homedir()) {
  if (env.TEAM_HUB_AGENT_BRIDGE_FILE) {
    return env.TEAM_HUB_AGENT_BRIDGE_FILE;
  }

  const data = env.TEAM_HUB_DESKTOP_DIR
    ? env.TEAM_HUB_DESKTOP_DIR
    : platform === 'darwin'
      ? join(home, 'Library', 'Application Support', 'team-hub-desktop')
      : platform === 'win32'
        ? join(env.APPDATA ?? join(home, 'AppData', 'Roaming'), 'team-hub-desktop')
        : join(env.XDG_DATA_HOME || join(home, '.local', 'share'), 'team-hub-desktop');

  return join(data, 'state', 'agent-bridge.json');
}

function json(text, what) {
  if (text === undefined) {
    return undefined;
  }

  try {
    return JSON.parse(text);
  } catch {
    throw new UsageError(`${what} is not JSON: ${text}`);
  }
}

function needs(value, what) {
  if (value === undefined || value === '') {
    throw new UsageError(`Say ${what}.`);
  }

  return value;
}

/** An expression on one line is returned; anything else is run as it is. */
export function body(script) {
  return /\breturn\b/.test(script) || /[;\n]/.test(script.trim()) ? script : `return (${script});`;
}

/** The request the command line asks for, and the file to read the bridge from. */
export function parse(argv, env = process.env) {
  const words = [];
  let timeoutMs;
  let file;

  for (let index = 0; index < argv.length; index += 1) {
    if (argv[index] === '--timeout') {
      timeoutMs = Number(argv[(index += 1)]);

      if (!Number.isInteger(timeoutMs) || timeoutMs <= 0) {
        throw new UsageError('--timeout takes milliseconds.');
      }
    } else if (argv[index] === '--file') {
      file = needs(argv[(index += 1)], 'the file after --file');
    } else {
      words.push(argv[index]);
    }
  }

  const [command, first, second] = words;
  const timed = (request) => (timeoutMs === undefined ? request : { ...request, timeoutMs });
  let request;

  switch (command) {
    case 'status':
    case 'show':
    case 'snapshot':
      request = { op: command };
      break;
    case 'click':
      request = { op: 'click', target: needs(first, 'what to click') };
      break;
    case 'fill':
      request = { op: 'fill', target: needs(first, 'which field'), value: needs(second, 'the value') };
      break;
    case 'wait':
      request = timed({ op: 'wait', text: needs(first, 'the text to wait for') });
      break;
    case 'hub':
    case 'invoke': {
      const args = json(second, 'The arguments');
      request = timed({ op: command, command: needs(first, 'the command'), ...(args === undefined ? {} : { args }) });
      break;
    }
    case 'settings': {
      const changes = json(first, 'The changes');
      request = changes === undefined ? { op: 'settings' } : { op: 'settings', changes };
      break;
    }
    case 'eval':
      request = timed({ op: 'eval', script: body(needs(first, 'the script')) });
      break;
    default:
      throw new UsageError(command ? `No command ${command}.` : 'Say what to do.');
  }

  return { request, file: file ?? bridgeFile(env) };
}

/** Where to read how to let an agent's sandbox reach the bridge. */
const SANDBOX_HELP = 'apps/desktop/README.md, "Driving a debug build from an agent"';

/**
 * What to print, and the exit code, when the request could not be sent. A connection the system
 * refuses to make (EPERM, EACCES) is an agent's sandbox; a refused one is either no app or a
 * sandbox that gives the command a loopback of its own, which cannot be told apart from here.
 */
export function failure(error, bridge, file) {
  const address = `${bridge.host ?? '127.0.0.1'}:${bridge.port}`;

  if (error.code === 'EPERM' || error.code === 'EACCES') {
    return {
      code: 2,
      message: `The connection to ${address} is not allowed (${error.code}): an agent's sandbox probably keeps this command off the network. Let it reach 127.0.0.1, or run it outside the sandbox; see ${SANDBOX_HELP}.`,
    };
  }

  if (error.code === 'ECONNREFUSED') {
    return {
      code: 2,
      message: `Nothing listens on ${address}. Either the app (pid ${bridge.pid}) that wrote ${file} is not running (start it with \`npm run tauri:agent\`), or an agent's sandbox gives this command a 127.0.0.1 of its own (run it outside the sandbox; see ${SANDBOX_HELP}).`,
    };
  }

  return { code: 1, message: error.message };
}

/** Sends one request to the bridge and gives its value, or throws its error. */
export function send(request, { host = '127.0.0.1', port, token }) {
  return new Promise((resolve, reject) => {
    const socket = connect({ host, port });
    let received = '';

    socket.setEncoding('utf8');
    socket.on('connect', () => socket.write(`${JSON.stringify({ token, ...request })}\n`));
    socket.on('data', (chunk) => {
      received += chunk;

      const end = received.indexOf('\n');

      if (end >= 0) {
        socket.end();

        try {
          const answer = JSON.parse(received.slice(0, end));

          answer.ok ? resolve(answer.value) : reject(new Error(answer.error));
        } catch {
          reject(new Error(`The bridge answered something unexpected: ${received.slice(0, end)}`));
        }
      }
    });
    socket.on('error', (error) => reject(error));
    socket.on('close', () => reject(new Error('The bridge closed the connection without an answer.')));
  });
}

async function main(argv) {
  if (argv.length === 0 || argv.includes('--help') || argv.includes('-h')) {
    console.log(USAGE);

    return 0;
  }

  let parsed;

  try {
    parsed = parse(argv);
  } catch (error) {
    if (error instanceof UsageError) {
      console.error(`${error.message}\n\n${USAGE}`);

      return 64;
    }

    throw error;
  }

  let bridge;

  try {
    bridge = JSON.parse(readFileSync(parsed.file, 'utf8'));
  } catch (error) {
    console.error(`No bridge to talk to: ${parsed.file} cannot be read (${error.code ?? error.message}). Start the app with \`npm run tauri:agent\` in apps/desktop.`);

    return 2;
  }

  try {
    const value = await send(parsed.request, bridge);

    console.log(typeof value === 'string' ? value : JSON.stringify(value, null, 2));

    return 0;
  } catch (error) {
    const { code, message } = failure(error, bridge, parsed.file);

    console.error(message);

    return code;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exitCode = await main(process.argv.slice(2));
}
