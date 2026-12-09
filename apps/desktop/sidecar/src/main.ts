/**
 * The helper of the `claude-code` engine: runs one turn of one agent thread through the
 * Claude Agent SDK.
 *
 * The desktop core starts this process, writes one `start` line to its standard input and
 * reads events from its standard output, one JSON object per line (the types are generated
 * from the core: `ToSidecar` and `FromSidecar`; the contract is docs/sidecar-protocol.md).
 * `stop`, or the input closing, ends the turn and the process together with everything it
 * started.
 *
 * The process holds no token of team-hub and makes no request to it: the tracker's tools are
 * relayed to the core as `request` lines and answered with `reply` lines.
 *
 * This file only puts the parts together: the engine-neutral loop (`protocol.ts`) runs the
 * engine (`claude-code.ts`). Its name and its `main` stay: the installed app and `launch.mjs`
 * start `main.ts` and call `main()`.
 */
import { realpathSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

import { claudeCode } from './claude-code.ts';
import { serve } from './protocol.ts';

export { optionsFor } from './claude-code.ts';

/** The helper's whole life: `ready`, one turn, the end. `launch.mjs` calls it in an installed app. */
export const main = () => serve(claudeCode);

/**
 * Whether this file is what Node was started with (`node src/main.ts`: development, the tests,
 * `TEAM_HUB_SIDECAR`), and not imported. Compared as addresses: a path with a space in it, or
 * a Windows one, is not its own address with `file://` put in front.
 */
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
