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

test('the freeze is said to keep the organization\'s data as it is, as the server\'s refusal says, not each person\'s own account', () => {
  const source = readFileSync(new URL('../src/components/org-deletion.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);
  const banner = phrases.find((phrase) => phrase.startsWith('This organization will be deleted'));

  assert.ok(banner, 'the banner everybody sees');
  assert.match(banner, /Until then its data can only be read/);
  assert.match(banner, /can still change their own account and leave/);
  // No text says the organization as a whole, members' own settings included, can only be read.
  assert.deepEqual(phrases.filter((phrase) => /\b(?:it|It) can only be read\b/.test(phrase)), []);
  assert.match(pl[banner], /jej dane można tylko przeglądać/);
});

test('a write refused because the organization is to be deleted tells the page, and no other refusal does', async () => {
  const { ApiError, ORG_FROZEN, api, onOrgFrozen } = await import('../src/api.ts');
  const answer = (status: number, body: unknown): typeof fetch =>
    (async () => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } })) as typeof fetch;
  const realFetch = globalThis.fetch;
  let told = 0;
  onOrgFrozen(() => told++);

  try {
    globalThis.fetch = answer(423, { error: { code: ORG_FROZEN, message: 'This organization is to be deleted' } });
    await assert.rejects(api.post('/api/issues', { summary: 'a draft' }), (error: unknown) => error instanceof ApiError && error.status === 423 && error.code === ORG_FROZEN);
    assert.equal(told, 1);

    globalThis.fetch = answer(423, { error: { code: 'locked', message: 'Locked' } });
    await assert.rejects(api.post('/api/issues', {}));
    globalThis.fetch = answer(409, { error: { code: ORG_FROZEN, message: 'Conflict' } });
    await assert.rejects(api.post('/api/issues', {}));
    assert.equal(told, 1, 'only a 423 with its code');
  } finally {
    onOrgFrozen(null);
    globalThis.fetch = realFetch;
  }
});
