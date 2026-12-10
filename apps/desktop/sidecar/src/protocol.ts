/**
 * The engine-neutral half of a helper: the JSON lines on standard input and output, the
 * request/reply bridge to the core, and the life of the process. An engine (the Claude
 * Agent SDK in `claude-code.ts`, another one beside it) only turns one `start` into events
 * and requests; everything here stays the same for every engine.
 *
 * The contract is written down in docs/sidecar-protocol.md; the message types are generated
 * from the core (`apps/desktop/core/src/protocol.rs`).
 */
import { createInterface } from 'node:readline';

import type { AgentEvent } from '../../ui/src/bindings/AgentEvent.ts';
import type { FromSidecar } from '../../ui/src/bindings/FromSidecar.ts';
import type { ToSidecar } from '../../ui/src/bindings/ToSidecar.ts';

export type Start = Extract<ToSidecar, { type: 'start' }>;
export type Reply = Extract<ToSidecar, { type: 'reply' }>;

/** `protocol::PROTOCOL_VERSION` of the core. */
export const PROTOCOL = 1;
/** `protocol::DEFAULT_ENGINE` of the core: what a start without `engine` is for. */
export const DEFAULT_ENGINE = 'claude-code';
/** How long the process waits for its engine to wind down after `stop` before it kills its group. */
const GRACE_MS = 1500;

/** Asks the core (a `request` line) and resolves with its `reply`; a refusal throws its reason. */
export type CallCore = (tool: string, input: unknown) => Promise<unknown>;

/** What an engine gets for its one turn. */
export type Turn = {
  /** Says something to the core: an `event` line. */
  emit: (event: AgentEvent) => void;
  callCore: CallCore;
  /** Aborted on `stop` or when the input closes: the engine ends its work. */
  signal: AbortSignal;
};

/**
 * One engine: runs the turn a `start` describes, emitting `session`, `assistant`, `tool`
 * and, last, `result` events. It throws for an error; the loop says that as an `error` event,
 * unless the turn was stopped.
 */
export type Engine = {
  /** The name a start's `engine` carries for it, e.g. `claude-code`. */
  name: string;
  /**
   * Other names a start's `engine` may carry for the same program run another way: `codex-login`,
   * Codex on the person's own sign-in instead of a key (TEAM-100).
   */
  also?: string[];
  run: (start: Start, turn: Turn) => Promise<void>;
};

const send = (message: FromSidecar) => process.stdout.write(`${JSON.stringify(message)}\n`);

/** Says an error and ends the process once the line is out. */
const failAndExit = (message: string) => {
  process.stdout.write(`${JSON.stringify({ type: 'event', event: { kind: 'error', message } } satisfies FromSidecar)}\n`, () => process.exit(1));
};

/** Ends this process and what it started: it leads its own process group. */
const endGroup = (code: number) => {
  try {
    if (process.platform !== 'win32') {
      process.kill(-process.pid, 'SIGKILL');
    }
  } catch {
    // Not a group leader (started by hand): only this process ends.
  }

  process.exit(code);
};

/** Aborts the engine, and ends the group once the turn has wound down or the grace is over. */
const end = (abort: AbortController, code: number) => {
  abort.abort();
  setTimeout(() => endGroup(code), GRACE_MS).unref();
};

/** Whether an event ends a turn: after `stop` a helper sends none, so the thread ends as stopped. */
const endsTurn = (event: AgentEvent) => event.kind === 'result' || event.kind === 'error';

/** The request/reply bridge: each request gets the next number, and waits for its reply. */
const bridge = () => {
  const replies = new Map<number, (reply: Reply) => void>();
  let requests = 0;

  const callCore: CallCore = async (tool, input) => {
    requests += 1;

    const request = requests;
    const reply = await new Promise<Reply>((resolve) => {
      replies.set(request, resolve);
      send({ type: 'request', request, tool, input: input as never });
    });

    replies.delete(request);

    if (!reply.ok) {
      throw new Error(typeof reply.result === 'string' ? reply.result : JSON.stringify(reply.result));
    }

    return reply.result;
  };

  return { callCore, answer: (reply: Reply) => replies.get(reply.request)?.(reply) };
};

/**
 * The helper's whole life: `ready`, one turn of `engine`, the end. A start for another
 * engine is refused with an `error` event: the runner picked the wrong helper, and running
 * the turn on this engine would be a silent fallback.
 */
export const serve = async (engine: Engine) => {
  const abort = new AbortController();
  const { callCore, answer } = bridge();
  const engineTurn: Turn = {
    emit: (event) => {
      if (!(abort.signal.aborted && endsTurn(event))) {
        send({ type: 'event', event });
      }
    },
    callCore,
    signal: abort.signal,
  };
  let turn: Promise<void> | undefined;

  send({ type: 'ready', protocol: PROTOCOL });

  for await (const line of createInterface({ input: process.stdin })) {
    let message: ToSidecar;

    try {
      message = JSON.parse(line) as ToSidecar;
    } catch {
      continue;
    }

    if (message.type === 'start' && !turn) {
      const asked = message.engine?.trim() || DEFAULT_ENGINE;

      if (asked !== engine.name && !engine.also?.includes(asked)) {
        turn = Promise.resolve();
        failAndExit(`This helper runs the ${engine.name} engine, not ${asked}; the runner started the wrong helper for this thread.`);
        continue;
      }

      turn = engine
        .run(message, engineTurn)
        .catch((reason: unknown) => {
          engineTurn.emit({ kind: 'error', message: reason instanceof Error ? reason.message : String(reason) });
        })
        // A stopped turn still ends what the agent started, not only the engine.
        .then(() => (abort.signal.aborted ? endGroup(0) : process.exit(0)));
    }

    if (message.type === 'stop') {
      end(abort, 0);
    }

    if (message.type === 'reply') {
      answer(message);
    }
  }

  // The input closed: whoever started this process is gone, and no agent works on unseen.
  end(abort, turn ? 1 : 0);
};
