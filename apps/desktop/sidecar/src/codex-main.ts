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
import { codex } from './codex.ts';
import { startedDirectly } from './entry.ts';
import { serve } from './protocol.ts';

/** The helper's whole life: `ready`, one turn, the end. */
export const main = () => serve(codex);

if (startedDirectly(import.meta.url)) {
  void main();
}
