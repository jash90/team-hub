/**
 * The tracker's tools for a Codex thread: a small MCP server that Codex starts from the
 * thread's settings (`[mcp_servers.team-hub]`) and talks to on its standard input and output.
 *
 * It holds nothing and decides nothing. It connects to the socket the Codex helper opened
 * (`codex.ts`), greets it with the nonce it was given, and relays: the list of tools, and each
 * call, which the helper checks against the tool's limits and sends to the core as a
 * `request`. So a call takes the same way as from the Claude Code helper, and this process
 * never talks to team-hub.
 *
 *   node codex-bridge.ts <socket>       with TEAM_HUB_BRIDGE_NONCE set
 *
 * MCP over stdio is JSON-RPC 2.0, one message per line
 * (https://modelcontextprotocol.io/specification/2025-06-18/basic/transports#stdio).
 */
import { connect } from 'node:net';
import { createInterface } from 'node:readline';

import { HUB_INSTRUCTIONS, HUB_SERVER } from './hub-tools.ts';

type Rpc = { jsonrpc?: string; id?: number | string | null; method?: string; params?: { protocolVersion?: string; name?: string; arguments?: unknown } };

const socketPath = process.argv[2];
const nonce = process.env.TEAM_HUB_BRIDGE_NONCE ?? '';

if (!socketPath || !nonce) {
  process.stderr.write('The team-hub bridge needs the helper\'s socket and its nonce.\n');
  process.exit(2);
}

const helper = connect(socketPath);
const waiting = new Map<number, (result: unknown) => void>();
let asked = 0;

helper.on('error', (error) => {
  process.stderr.write(`The team-hub bridge lost the helper: ${error.message}\n`);
  process.exit(1);
});
helper.on('close', () => process.exit(0));
helper.write(`${JSON.stringify({ nonce })}\n`);

createInterface({ input: helper }).on('line', (line) => {
  try {
    const answer = JSON.parse(line) as { id: number; result: unknown };

    waiting.get(answer.id)?.(answer.result);
    waiting.delete(answer.id);
  } catch {
    // Not an answer: skipped.
  }
});

/** Asks the helper and waits for its answer. */
const ask = (op: string, more: Record<string, unknown> = {}) =>
  new Promise<unknown>((resolve) => {
    asked += 1;
    waiting.set(asked, resolve);
    helper.write(`${JSON.stringify({ id: asked, op, ...more })}\n`);
  });

const send = (message: unknown) => process.stdout.write(`${JSON.stringify(message)}\n`);

const answer = async (message: Rpc): Promise<unknown> => {
  switch (message.method) {
    case 'initialize':
      return {
        protocolVersion: message.params?.protocolVersion ?? '2025-06-18',
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: HUB_SERVER, version: '0.1.0' },
        instructions: HUB_INSTRUCTIONS,
      };
    case 'ping':
      return {};
    case 'tools/list':
      return { tools: await ask('list') };
    case 'tools/call': {
      const { text, isError } = (await ask('call', { name: message.params?.name, arguments: message.params?.arguments ?? {} })) as { text: string; isError: boolean };

      return { content: [{ type: 'text', text }], isError };
    }
    default:
      throw Object.assign(new Error(`Method not found: ${message.method}`), { code: -32601 });
  }
};

for await (const line of createInterface({ input: process.stdin })) {
  let message: Rpc;

  try {
    message = JSON.parse(line) as Rpc;
  } catch {
    send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error' } });
    continue;
  }

  // A notification (no id) needs no answer.
  if (message.id === undefined || message.id === null || !message.method) {
    continue;
  }

  const id = message.id;

  answer(message).then(
    (result) => send({ jsonrpc: '2.0', id, result }),
    (error: Error & { code?: number }) => send({ jsonrpc: '2.0', id, error: { code: error.code ?? -32603, message: error.message } }),
  );
}

process.exit(0);
