// A long text that changes elsewhere while somebody reads it (TEAM-195, `web/src/held.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { heldOr } from '../src/held.ts';

type Version = { body: string; version: number };

const text = (version: Version) => version.body;
const first = { id: 7, value: { body: 'The plan', version: 1 } };
const next = { body: 'Another plan', version: 2 };

test('the version somebody reads stays when a newer one arrives', () => {
  assert.equal(heldOr(first, 7, next, text, null), first);
  assert.equal(heldOr(first, 7, { body: '', version: 3 }, text, null), first, 'also when the text was removed');
});

test('what is known of the same text is brought up to date', () => {
  assert.deepEqual(heldOr(first, 7, { body: 'The plan', version: 2 }, text, null).value.version, 2);
});

test('somebody writing the first text is told that another one came meanwhile', () => {
  const empty = { id: 7, value: { body: '', version: 1 } };

  assert.equal(heldOr(empty, 7, next, text, null, true), empty);
  assert.equal(heldOr(empty, 7, next, text, 'Another plan', true).value, next, 'their own, once it is saved');
});

test('nothing is held for nobody: an empty text, another document, or what was written on this page', () => {
  assert.equal(heldOr({ id: 7, value: { body: ' \n', version: 1 } }, 7, next, text, null).value, next);
  assert.equal(heldOr(first, 8, next, text, null).value, next);
  assert.equal(heldOr(first, 7, next, text, 'Another plan').value, next);
  assert.equal(heldOr(first, 7, next, text, 'What I wrote before somebody else changed it'), first);
});
