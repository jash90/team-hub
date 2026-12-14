/**
 * The helper of explorations on the person's own Claude subscription (TEAM-157; the bridge is
 * `claude-explore.ts`). The desktop core starts it with the person's own environment:
 *
 *   node claude-explore-main.ts --probe   one `probe` line: whether Claude Code here is signed in
 *                                         to a Claude subscription (not an API key); no model call
 *   node claude-explore-main.ts           reads one line, `{ "token": "…", "model": "…" }`, says
 *                                         `listening` with the bridge's loopback address, says
 *                                         `limited` when the subscription's usage limit is reached,
 *                                         and ends when its input closes
 *
 * Every line it writes is one JSON object (`Said`). An installed app starts it through `launch.mjs`,
 * which calls `main()`, as it does the agent's helper (`main.ts`).
 */
import { realpathSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

import { bridge, probe, type Said } from './claude-explore.ts';

const say = (line: Said) => {
  process.stdout.write(`${JSON.stringify(line)}\n`);
};

const firstLine = () =>
  new Promise<string | undefined>((resolve) => {
    const lines = createInterface({ input: process.stdin });

    lines.once('line', (line) => {
      // Before `close`, which says "no line" at once.
      resolve(line);
      lines.close();
    });
    lines.once('close', () => resolve(undefined));
  });

/** The helper's whole life: the probe, or the bridge until its input closes. */
export const main = async () => {
  if (process.argv.includes('--probe')) {
    say(await probe());
    process.exit(0);
  }

  const line = await firstLine();
  let start: { token?: unknown; model?: unknown } = {};

  try {
    start = JSON.parse(line ?? '{}') as typeof start;
  } catch {
    start = {};
  }

  if (typeof start.token !== 'string' || start.token.length < 16 || typeof start.model !== 'string' || start.model.trim() === '') {
    process.stderr.write('The Claude helper needs a token and a model on its first line.\n');
    process.exit(2);
  }

  const server = await bridge({ token: start.token, model: start.model.trim(), say });
  const end = () => {
    server.close();
    process.exit(0);
  };

  // The job is over when the desktop app closes the helper's input.
  process.stdin.on('end', end);
  process.stdin.on('close', end);
  process.stdin.resume();
};

/** Whether this file is what Node was started with, and not imported (see `main.ts`). */
const startedDirectly = () => {
  try {
    return process.argv[1] !== undefined && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href;
  } catch {
    return false;
  }
};

if (startedDirectly()) {
  void main();
}
