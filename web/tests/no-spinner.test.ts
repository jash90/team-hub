// Nothing in the app spins (TEAM-141): a wait for content shows a skeleton in its shape, and work
// under way with nothing to sketch shows `Working`, a pulsing dot (`components/ui/skeleton.tsx`).
// This keeps the wheel from coming back, in the web app, its modules and the desktop app.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const modules = join(root, 'modules');
const folders = [join(root, 'web/src'), join(root, 'apps/desktop/ui/src'), ...readdirSync(modules).map((name) => join(modules, name, 'web'))];
// The scaffold writes the first screen of every new module.
const scaffold = join(root, 'scripts/new-module.sh');

function files(folder: string): string[] {
  let names: string[];

  try {
    names = readdirSync(folder);
  } catch {
    return [];
  }

  return names.flatMap((name) => {
    const path = join(folder, name);

    if (statSync(path).isDirectory()) {
      return name === 'node_modules' || name === 'dist' ? [] : files(path);
    }

    return /\.(tsx?|css)$/.test(name) ? [path] : [];
  });
}

// The component, its class and the rotation it was drawn with.
const WHEEL = /\bSpinner\b|\bspinner(-row)?\b|@keyframes spin\b/;

test('no screen draws a spinner', () => {
  const found = [...folders.flatMap(files), scaffold].flatMap((path) =>
    readFileSync(path, 'utf8')
      .split('\n')
      .map((line, index) => ({ line, at: `${relative(root, path)}:${index + 1}` }))
      .filter(({ line }) => WHEEL.test(line))
      .map(({ line, at }) => `${at}: ${line.trim()}`),
  );

  assert.ok(folders.flatMap(files).length > 100, 'the folders were found');
  assert.deepEqual(found, []);
});
