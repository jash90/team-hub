/**
 * The helper of the `codex` engine: runs one turn of one agent thread through the Codex CLI
 * (`codex.ts`), speaking the same protocol as the Claude Code helper (`main.ts`;
 * docs/sidecar-protocol.md).
 *
 *   node codex-main.ts [--codex <path of the Codex CLI>]
 *
 * Without `--codex` the CLI is `codex` on PATH. It must be version `CODEX_VERSION`; the turn
 * fails with what to install when it is missing or another version.
 */
import { realpathSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

import { codex } from './codex.ts';
import { serve } from './protocol.ts';

/** The helper's whole life: `ready`, one turn, the end. */
export const main = () => serve(codex);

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
