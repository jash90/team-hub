/**
 * The `codex` engine: one turn of a thread through the Codex CLI, `codex exec --json`
 * (docs/engines-and-providers.md § Engine: Codex CLI).
 *
 * Codex is a program of its own, not a library: this module writes the thread's settings into
 * a Codex home of the thread's own (`CODEX_HOME`, so nothing of the person's or the runner's
 * Codex setup is read), starts `codex exec` with the prompt on its standard input, turns the
 * JSON lines it prints into the protocol's events, and offers the tracker's tools through a
 * small MCP server (`codex-bridge.ts`) that relays every call back here and on to the core.
 *
 * What holds the agent: Codex's own sandbox with a permission profile made from the start's
 * sandbox policy (reads and writes only where the policy says, no network), approvals never
 * asked for, and every feature that would reach past the thread (web search, sub-agents, apps,
 * plugins, hooks, memories) switched off. Codex has no file tool that reads: its agent reads
 * with the shell and writes with `apply_patch`, both under that sandbox. So a thread without a
 * sandbox is refused, never run unconfined.
 */
import { execFile, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { delimiter, dirname, isAbsolute, join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

import { z } from 'zod';

import type { AgentEvent } from '../../ui/src/bindings/AgentEvent.ts';
import { withoutMentions } from './confine.ts';
import { HUB_SERVER, type HubToolSpec, hubTools, relay } from './hub-tools.ts';
import type { CallCore, Engine, Start, Turn } from './protocol.ts';

/** The Codex CLI this helper is written and tested against: its settings and its events. */
export const CODEX_VERSION = '0.175.0';
/** How to get it, for the message when it is missing. */
export const CODEX_INSTALL = `npm install --global @openai/codex@${CODEX_VERSION}`;
/** The variable `codex exec` reads an OpenAI key from, ahead of any stored sign-in. */
export const KEY_VARIABLE = 'CODEX_API_KEY';
/**
 * Where to reach OpenAI instead of its own address, from the runner's environment (a proxy,
 * or the security suite's stand-in for the model). Codex reads no such variable itself; the
 * helper writes it into the thread's settings as `openai_base_url`.
 */
export const BASE_URL_VARIABLE = 'OPENAI_BASE_URL';
/** The permission profile the thread's settings define and select. */
export const PROFILE = 'team-hub-thread';
/** The folder in the helper's home that holds one Codex home per thread. */
export const HOMES = '.team-hub-codex';

const DETAIL_LENGTH = 400;
const BRIDGE = fileURLToPath(new URL('./codex-bridge.ts', import.meta.url));

/**
 * Codex's features a thread must not have: they reach past the working tree and the tracker's
 * tools (sub-agents, apps, plugins, browsers, image and web tools), load instructions or
 * programs from disk (hooks, memories), or wait for a person (asking for permissions).
 */
export const FEATURES_OFF = [
  'multi_agent',
  'multi_agent_v2',
  'apps',
  'plugins',
  'hooks',
  'memories',
  'goals',
  'browser_use',
  'computer_use',
  'image_generation',
  'code_mode',
  'skill_mcp_dependency_install',
  'request_permissions_tool',
  'default_mode_request_user_input',
  'standalone_web_search',
] as const;

// ---------- the Codex CLI ----------

/** The Codex command: what the runner named with `--codex <path>`, else `codex` on PATH. */
export const codexCommand = (argv: string[] = process.argv.slice(2)) => {
  const at = argv.indexOf('--codex');

  return at >= 0 && argv[at + 1]?.trim() ? argv[at + 1].trim() : 'codex';
};

/** A command's file: itself when it names a path, else the first match on PATH. */
const resolved = (command: string, path = process.env.PATH ?? '') => {
  const found = command.includes('/') ? command : path.split(delimiter).map((folder) => join(folder, command)).find((candidate) => existsSync(candidate));

  try {
    return found ? realpathSync(found) : undefined;
  } catch {
    return undefined;
  }
};

/**
 * The folder Codex's own program is in, which its sandbox must let it read: it starts itself
 * again inside the sandbox. An npm install (`…/node_modules/@openai/codex/bin/codex.js`, the
 * program in a package beside it) gives the `@openai` folder; a program on its own, its folder.
 */
export const codexFolder = (file: string) => (file.endsWith(join('codex', 'bin', 'codex.js')) ? dirname(dirname(dirname(file))) : dirname(file));

/** The version `codex --version` prints: `codex-cli 0.175.0` → `0.175.0`. */
export const versionIn = (said: string) => /(\d+\.\d+\.\d+[^\s]*)/.exec(said)?.[1];

/**
 * Checks that the Codex CLI is there and is the version this helper expects, or says what to
 * do. A version this helper does not know could read the thread's settings differently.
 */
export const checkCodex = (command: string) =>
  new Promise<void>((resolve, reject) => {
    execFile(command, ['--version'], { timeout: 30_000 }, (error, stdout) => {
      if (error && (error as NodeJS.ErrnoException).code === 'ENOENT') {
        reject(new Error(`The Codex CLI is not installed on this runner (looked for "${command}"). Install version ${CODEX_VERSION}: ${CODEX_INSTALL}`));
      } else if (error) {
        reject(new Error(`The Codex CLI ("${command}") did not start: ${error.message}`));
      } else if (versionIn(stdout) !== CODEX_VERSION) {
        reject(
          new Error(
            `This runner's Codex CLI is version ${versionIn(stdout) ?? 'unknown'}, and the helper needs ${CODEX_VERSION}, whose settings it was checked against. Install it: ${CODEX_INSTALL}`,
          ),
        );
      } else {
        resolve();
      }
    });
  });

// ---------- the thread's settings ----------

/** A TOML string: JSON's escapes are TOML's. */
const quoted = (text: string) => JSON.stringify(text);

/** The core's git settings in `env`: the excludes file the thread's git must read. */
const filesNamedIn = (env: Record<string, string>) =>
  Object.entries(env)
    .filter(([name, value]) => /^GIT_CONFIG_KEY_\d+$/.test(name) && value === 'core.excludesFile')
    .map(([name]) => env[name.replace('KEY', 'VALUE')])
    .filter((path): path is string => Boolean(path) && isAbsolute(path));

export type Settings = {
  /** The bridge's command line, and the secret it greets the helper with. */
  bridge: { command: string; args: string[]; nonce: string; socket: string };
  /** Folders Codex's own program is in. */
  readable: string[];
  /** `openai_base_url`, from the runner's environment; none: OpenAI's own address. */
  baseUrl?: string;
};

/**
 * The thread's `config.toml`: nothing secret in it, written fresh for every turn. Only the
 * `start` decides what the agent may do; the person's and the repository's Codex settings are
 * never read (the home is the thread's own, and a project is never trusted).
 */
export const configFor = (start: Start, settings: Settings, tools: HubToolSpec[], exists: (path: string) => boolean = existsSync) => {
  const sandbox = start.sandbox;

  if (!sandbox) {
    throw new Error('A Codex thread needs a sandbox.');
  }

  // Everything outside the folders opened below is closed already (`:root`). A rule for a
  // path in a closed folder would only make the sandbox try to build it there (bubblewrap
  // fails with "Can't mkdir … Read-only file system"), so the narrower rules are written for
  // what lies inside an open folder, and is there.
  const writable = [start.cwd, ...sandbox.writable];
  const inside = (path: string, folders: string[]) => folders.some((folder) => path === folder || path.startsWith(`${folder.replace(/\/+$/, '')}/`));
  const opened = [...writable, ...settings.readable];

  const filesystem = new Map<string, string>([
    // Nothing is readable but what Codex counts as the minimum to run programs, and the tree.
    [':root', 'deny'],
    [':minimal', 'read'],
    [':tmpdir', 'deny'],
    [':slash_tmp', 'deny'],
  ]);

  for (const folder of [...settings.readable, ...filesNamedIn(start.env)]) {
    filesystem.set(folder, 'read');
  }

  for (const folder of sandbox.writable) {
    filesystem.set(folder, 'write');
  }

  // Kept from being written where it lies in a writable folder; never opened by being named.
  for (const path of sandbox.protected.filter((path) => inside(path, writable) && exists(path))) {
    filesystem.set(path, 'read');
  }

  // A deny wins over a read or write rule for the same path, and is written last.
  for (const path of sandbox.unreadable.filter((path) => inside(path, opened) && exists(path))) {
    filesystem.set(path, 'deny');
  }

  const names = tools.map((known) => known.name);
  const lines = [
    `model = ${quoted(start.model)}`,
    'approval_policy = "never"',
    `default_permissions = ${quoted(PROFILE)}`,
    'web_search = "disabled"',
    // The repository's AGENTS.md is not loaded from disk: its instructions arrive in `rules`.
    'project_doc_max_bytes = 0',
    'check_for_update_on_startup = false',
    'allow_login_shell = false',
    `developer_instructions = ${quoted(start.rules)}`,
    ...(settings.baseUrl ? [`openai_base_url = ${quoted(settings.baseUrl)}`] : []),
    '',
    '[history]',
    'persistence = "none"',
    '',
    '[analytics]',
    'enabled = false',
    '',
    '[feedback]',
    'enabled = false',
    '',
    '[features]',
    ...FEATURES_OFF.map((feature) => `${feature} = false`),
    '',
    // The agent's commands get the helper's environment without anything that looks like a
    // key, a secret or a token (Codex's own exclusions), and the start's `env` on top.
    '[shell_environment_policy]',
    'inherit = "all"',
    'ignore_default_excludes = false',
    `set = { ${Object.entries(start.env)
      .map(([name, value]) => `${quoted(name)} = ${quoted(value)}`)
      .join(', ')} }`,
    '',
    `[permissions.${PROFILE}]`,
    'extends = ":workspace"',
    '',
    `[permissions.${PROFILE}.filesystem]`,
    ...[...filesystem].map(([path, access]) => `${quoted(path)} = ${quoted(access)}`),
    '',
    `[permissions.${PROFILE}.network]`,
    'enabled = false',
    '',
    `[mcp_servers.${quoted(HUB_SERVER)}]`,
    `command = ${quoted(settings.bridge.command)}`,
    `args = [${[...settings.bridge.args, settings.bridge.socket].map(quoted).join(', ')}]`,
    `env = { TEAM_HUB_BRIDGE_NONCE = ${quoted(settings.bridge.nonce)} }`,
    'required = true',
    'startup_timeout_sec = 30',
    'tool_timeout_sec = 3600',
    `enabled_tools = [${names.map(quoted).join(', ')}]`,
    // Nobody is there to approve a call: every tool of the tracker is approved, because each
    // is a read or a proposal the core decides on.
    'default_tools_approval_mode = "approve"',
    '',
  ];

  return lines.join('\n');
};

/** `codex exec`'s arguments for a turn: a new session, or the thread's earlier one. */
export const argumentsFor = (start: Start) => [
  'exec',
  '--json',
  '--skip-git-repo-check',
  // No execpolicy rules from the person's or the repository's files.
  '--ignore-rules',
  '--cd',
  start.cwd,
  ...(start.resume ? ['resume', start.resume] : []),
  // The prompt comes on standard input.
  '-',
];

// ---------- the tracker's tools, for the bridge ----------

/** What the bridge offers Codex: each tool with its arguments in JSON Schema. */
export const bridgeTools = (start: Start, tools: HubToolSpec[]) =>
  tools.map((known) => ({
    name: known.name,
    description: known.description,
    inputSchema: known.readOnly
      ? (start.hub_tools.find((tool) => tool.name === known.name)?.input_schema ?? { type: 'object' })
      : z.toJSONSchema(z.object(known.shape)),
    ...(known.readOnly ? { annotations: { readOnlyHint: true } } : {}),
  }));

/**
 * A call the bridge relays: its arguments held to the tool's limits first (the ones the agent
 * was shown), then the call relayed to the core.
 */
export const callTool = async (tools: HubToolSpec[], callCore: CallCore, name: string, input: unknown) => {
  const known = tools.find((tool) => tool.name === name);

  if (!known) {
    return { text: `There is no tool called ${name}`, isError: true };
  }

  const checked = z.object(known.shape).safeParse(input ?? {});

  if (!checked.success) {
    return { text: `The arguments of ${name} are not valid: ${z.prettifyError(checked.error)}`, isError: true };
  }

  return relay(callCore, known.request)(checked.data);
};

/**
 * The helper's end of the bridge: a socket only this process and the bridge know, in a folder
 * only this user can open; a connection that does not greet with the nonce is closed.
 */
const listen = (socket: string, nonce: string, tools: HubToolSpec[], start: Start, callCore: CallCore) =>
  new Promise<Server>((resolve, reject) => {
    const server = createServer((connection) => {
      let greeted = false;

      createInterface({ input: connection }).on('line', (line) => {
        let message: { nonce?: string; id?: number; op?: string; name?: string; arguments?: unknown };

        try {
          message = JSON.parse(line);
        } catch {
          return;
        }

        if (!greeted) {
          greeted = message.nonce === nonce;

          if (!greeted) {
            connection.destroy();
          }

          return;
        }

        const answer = (result: unknown) => connection.write(`${JSON.stringify({ id: message.id, result })}\n`);

        if (message.op === 'list') {
          answer(bridgeTools(start, tools));
        } else if (message.op === 'call' && typeof message.name === 'string') {
          void callTool(tools, callCore, message.name, message.arguments).then(answer);
        }
      });
      connection.on('error', () => connection.destroy());
    });

    server.on('error', reject);
    server.listen(socket, () => resolve(server));
  });

// ---------- Codex's events ----------

type Usage = { input_tokens?: number; cached_input_tokens?: number; output_tokens?: number };
type Item = { id?: string; type?: string; text?: string; message?: string; command?: string; server?: string; tool?: string; arguments?: unknown; changes?: { path: string }[]; query?: string };
type CodexEvent = { type?: string; thread_id?: string; item?: Item; usage?: Usage; error?: { message?: string }; message?: string };

/** The running totals of a thread's session, kept in its Codex home between turns. */
export type Totals = { input_tokens: number; output_tokens: number };

/** The tool event for an item Codex starts or completes; none for an item that is no tool. */
export const toolOf = (item: Item): Extract<AgentEvent, { kind: 'tool' }> | undefined => {
  const detail = (value: unknown) => (typeof value === 'string' ? value : JSON.stringify(value ?? {})).slice(0, DETAIL_LENGTH);

  switch (item.type) {
    case 'command_execution':
      return { kind: 'tool', name: 'shell', detail: detail(item.command) };
    case 'mcp_tool_call':
      return { kind: 'tool', name: `mcp__${item.server}__${item.tool}`, detail: detail(item.arguments) };
    case 'file_change':
      return { kind: 'tool', name: 'apply_patch', detail: detail((item.changes ?? []).map((change) => change.path).join(', ')) };
    case 'web_search':
      return { kind: 'tool', name: 'web_search', detail: detail(item.query) };
    default:
      return undefined;
  }
};

/**
 * Turns Codex's events into the protocol's, one at a time. A turn ends on `turn.completed`
 * or `turn.failed`; Codex's top-level `error` events are not the end (it says
 * `Reconnecting…` that way), so the last one is only kept, for a turn that ends without either.
 */
export const translator = (totals: Totals, maxTurns: number) => {
  let said = '';
  let lastError = '';
  let tools = 0;
  let ended = false;

  const result = (ok: boolean, summary: string, usage?: Usage): AgentEvent => {
    ended = true;
    // Codex counts each turn on its own; the protocol wants the session's running totals.
    totals.input_tokens += usage?.input_tokens ?? 0;
    totals.output_tokens += usage?.output_tokens ?? 0;

    return { kind: 'result', ok, summary, cost_usd: null, turns: null, input_tokens: totals.input_tokens, output_tokens: totals.output_tokens };
  };

  return {
    /** The events one line of Codex's output becomes. */
    take(event: CodexEvent): AgentEvent[] {
      if (ended) {
        return [];
      }

      switch (event.type) {
        case 'thread.started':
          return event.thread_id ? [{ kind: 'session', session_id: event.thread_id }] : [];
        case 'item.started': {
          const tool = event.item && event.item.type !== 'file_change' ? toolOf(event.item) : undefined;

          return tool ? [tool] : [];
        }
        case 'item.completed': {
          const item = event.item ?? {};

          if (item.type === 'agent_message' && item.text?.trim()) {
            said = item.text;

            return [{ kind: 'assistant', text: item.text }];
          }

          if (item.type === 'error' && item.message?.trim()) {
            lastError = item.message;
          }

          if (toolOf(item)) {
            tools += 1;

            if (tools > maxTurns) {
              return [result(false, `The agent stopped after ${maxTurns} steps, the most this thread may take.`)];
            }
          }

          // A file change is reported once, when it is done.
          return item.type === 'file_change' && toolOf(item) ? [toolOf(item) as AgentEvent] : [];
        }
        case 'turn.completed':
          return [result(true, said || 'Done.', event.usage)];
        case 'turn.failed':
          return [result(false, event.error?.message || lastError || 'Codex could not finish the turn.')];
        case 'error':
          lastError = event.message ?? lastError;
          return [];
        default:
          return [];
      }
    },
    /** Whether a turn-ending event has been made. */
    get ended() {
      return ended;
    },
    /** What went wrong last, for a Codex that ended without ending its turn. */
    get lastError() {
      return lastError;
    },
  };
};

// ---------- one turn ----------

/** The thread's own Codex home, in the helper's home: its settings and its sessions. */
export const codexHome = (thread: number, home = process.env.HOME || homedir()) => join(home, HOMES, `thread-${thread}`);

/** Where a session's running totals are kept: by session, so that a thread id met again (another
 * data folder of the app) never adds to another session's count. */
const totalsFile = (home: string, session: string) => join(home, `team-hub-usage-${session.replace(/[^\w.-]/g, '_')}.json`);

const readTotals = (file: string): Totals => {
  try {
    const kept = JSON.parse(readFileSync(file, 'utf8')) as Totals;

    return { input_tokens: Number(kept.input_tokens) || 0, output_tokens: Number(kept.output_tokens) || 0 };
  } catch {
    return { input_tokens: 0, output_tokens: 0 };
  }
};

/** One turn: settings written, Codex run, its events said as the protocol's. */
const run = async (start: Start, turn: Turn) => {
  if (!start.sandbox) {
    throw new Error(
      'Codex runs every command and every edit of its agent in its sandbox, and this thread has none (this system cannot confine a shell). Run it on a runner with a working sandbox (bubblewrap on Linux).',
    );
  }

  const command = codexCommand();

  await checkCodex(command);

  const home = codexHome(start.thread);
  const folder = mkdtempSync(join(tmpdir(), 'th-codex-'));
  let server: Server | undefined;

  try {
    const socket = join(folder, 'bridge.sock');
    const nonce = randomBytes(24).toString('hex');
    const tools = hubTools(start.hub_tools, start.commit_tool);
    const program = resolved(command);

    mkdirSync(home, { recursive: true, mode: 0o700 });
    chmodSync(home, 0o700);
    chmodSync(folder, 0o700);
    writeFileSync(
      join(home, 'config.toml'),
      configFor(
        start,
        {
          bridge: { command: process.execPath, args: [BRIDGE], nonce, socket },
          readable: program ? [codexFolder(program)] : [],
          baseUrl: process.env[BASE_URL_VARIABLE]?.trim() || undefined,
        },
        tools,
      ),
      { mode: 0o600 },
    );
    server = await listen(socket, nonce, tools, start, turn.callCore);

    // The running totals of the session this turn continues; a new session starts at nothing.
    const totals = start.resume ? readTotals(totalsFile(home, start.resume)) : { input_tokens: 0, output_tokens: 0 };
    const events = translator(totals, start.max_turns);
    const child = spawn(command, argumentsFor(start), { cwd: start.cwd, env: { ...process.env, CODEX_HOME: home }, stdio: ['pipe', 'pipe', 'pipe'] });
    const complaints: string[] = [];
    const stop = () => child.kill('SIGTERM');
    const exited = new Promise<number | null>((resolve, reject) => {
      child.on('error', reject);
      child.on('close', (code) => resolve(code));
    });
    let session = start.resume ?? undefined;

    turn.signal.addEventListener('abort', stop, { once: true });
    child.stdin.on('error', () => {});
    child.stdin.end(withoutMentions(start.prompt));
    // Codex's own log lines go on: the core keeps the last of them for a helper that dies.
    createInterface({ input: child.stderr }).on('line', (line) => {
      complaints.push(line);
      complaints.splice(0, Math.max(0, complaints.length - 12));
      process.stderr.write(`${line}\n`);
    });

    try {
      for await (const line of createInterface({ input: child.stdout })) {
        let event: CodexEvent;

        try {
          event = JSON.parse(line) as CodexEvent;
        } catch {
          continue;
        }

        for (const said of events.take(event)) {
          turn.emit(said);

          if (said.kind === 'session') {
            session = said.session_id;
          }

          if (said.kind === 'result') {
            if (session) {
              writeFileSync(totalsFile(home, session), JSON.stringify(totals), { mode: 0o600 });
            }

            if (!said.ok) {
              stop();
            }
          }
        }
      }

      const code = await exited;

      if (!events.ended && !turn.signal.aborted) {
        throw new Error(`Codex ended without finishing the turn (exit code ${code}): ${events.lastError || complaints.at(-1) || 'it said nothing'}`);
      }
    } finally {
      turn.signal.removeEventListener('abort', stop);
    }
  } finally {
    server?.close();
    rmSync(folder, { recursive: true, force: true });
  }
};

export const codex: Engine = { name: 'codex', run };
