// Deleting an organization (`src/components/org-deletion.tsx`, TEAM-63): the notice everybody in it
// sees and the owners' card speak Polish too.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import './render.ts';

const { pl } = await import('../src/i18n/pl.ts');

test('every phrase of deleting an organization has Polish', () => {
  const source = readFileSync(new URL('../src/components/org-deletion.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);

  assert.ok(phrases.length >= 8, `${phrases.length}`);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), []);
});

test('a refused write to an organization that is to be deleted is recognised by its code', async () => {
  const api = readFileSync(new URL('../src/api.ts', import.meta.url), 'utf8');

  assert.match(api, /ORG_FROZEN = 'org_frozen'/);
  assert.match(api, /response\.status === 423 && error\?\.code === ORG_FROZEN/);
});
