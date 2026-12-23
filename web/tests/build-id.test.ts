// The name of a build of the interface (TEAM-195, `web/scripts/build-id.mjs`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { buildId } from '../scripts/build-id.mjs';

const files = ['assets/index-a1.js', 'assets/module-wiki-b2.css'];

test('equal builds have one name, in whatever order their files were written', () => {
  assert.equal(buildId('<html>', files), buildId('<html>', [...files].reverse()));
  assert.match(buildId('<html>', files), /^[0-9a-f]{16}$/);
});

test('another page, or any other file, is another build', () => {
  const names = new Set([buildId('<html>', files), buildId('<html lang="en">', files), buildId('<html>', [files[0], 'assets/module-wiki-c3.css']), buildId('<html>', [files[0]])]);

  assert.equal(names.size, 4);
});
