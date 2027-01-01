import assert from 'node:assert/strict';
import { mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

import { startedDirectly } from '../src/entry.ts';

test('a direct start follows a link and handles spaces, while importing never starts a helper', (context) => {
  const dir = mkdtempSync(join(tmpdir(), 'entry test '));
  context.after(() => rmSync(dir, { recursive: true, force: true }));
  const main = join(dir, 'main.ts');
  const link = join(dir, 'helper.ts');
  writeFileSync(main, '');
  const url = pathToFileURL(realpathSync(main)).href;
  assert.equal(startedDirectly(url, main), true);
  assert.equal(startedDirectly(import.meta.url, main), false);
  assert.equal(startedDirectly(url, link), false);
  symlinkSync(main, link);
  assert.equal(startedDirectly(url, link), true);
});
