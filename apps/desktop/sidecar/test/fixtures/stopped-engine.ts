/**
 * A helper whose engine starts a program of its own and, once stopped, still tries to end the
 * turn with a `result`: what `serve` must hold back, and what it must end with the group.
 */
import { spawn } from 'node:child_process';

import { serve } from '../../src/protocol.ts';

await serve({
  name: 'claude-code',
  run: async (_start, turn) => {
    const child = spawn('sleep', ['30'], { stdio: 'ignore' });

    turn.emit({ kind: 'tool', name: 'child', detail: String(child.pid) });
    await new Promise((resolve) => turn.signal.addEventListener('abort', resolve, { once: true }));
    turn.emit({ kind: 'result', ok: false, summary: 'aborted', cost_usd: null, turns: null, input_tokens: null, output_tokens: null });
  },
});
