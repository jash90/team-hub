// What an import from Jira asks the server for (`modules/jira/web/request.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { canKeepInSync, importRequest, leftOut, needsConsent, NO_OPTIONS } from '../../web/request.ts';

const mapping = { boardMode: 'scrum', types: [], statuses: [], priorities: [], users: [], createUsers: false } as never;

test('the settings page sends no mode, so the project stays tied to Jira as before', () => {
  const body = importRequest('WEB', NO_OPTIONS, mapping, null);

  assert.deepEqual(body, { projectKey: 'WEB', ...NO_OPTIONS, mapping });
  assert.ok(!('mode' in body));
});

test('the New project dialog says whether the project is copied once or kept in sync', () => {
  assert.equal(importRequest('WEB', NO_OPTIONS, mapping, 'copy').mode, 'copy');
  assert.equal(importRequest('WEB', { ...NO_OPTIONS, intoExisting: true }, mapping, 'sync').mode, 'sync');
  assert.equal(importRequest('WEB', { ...NO_OPTIONS, intoExisting: true }, mapping, 'sync').intoExisting, true);
});

test('only a project in Jira Cloud can be kept in sync', () => {
  assert.equal(canKeepInSync('cloud'), true);
  assert.equal(canKeepInSync('server'), false);
});

test('a project of the same key that was not imported is written into only when asked to', () => {
  const local = { name: 'Web', issueCount: 3, importedAt: null };

  assert.equal(needsConsent(null, NO_OPTIONS), false);
  assert.equal(needsConsent(local, NO_OPTIONS), true);
  assert.equal(needsConsent(local, { ...NO_OPTIONS, intoExisting: true }), false);
  assert.equal(needsConsent({ ...local, importedAt: '2026-01-01T00:00:00Z' }, NO_OPTIONS), false);
});

test('an import that left issues out shows them before the project opens', () => {
  const note = { key: 'WEB-2', reason: 'its comments or work logs are missing' };

  assert.equal(leftOut({ failed: [], skipped: [] }), false);
  assert.equal(leftOut({ failed: [note], skipped: [] }), true);
  assert.equal(leftOut({ failed: [], skipped: [note] }), true);
});
