import { realpathSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

/**
 * Whether this file is what Node was started with (`node src/main.ts`: development, the tests,
 * `TEAM_HUB_SIDECAR`), and not imported. Compared as addresses: a path with a space in it, or
 * a Windows one, is not its own address with `file://` put in front.
 */
export function startedDirectly(url: string, entry = process.argv[1]): boolean {
  try {
    return entry !== undefined && url === pathToFileURL(realpathSync(entry)).href;
  } catch {
    return false;
  }
}
