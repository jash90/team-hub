// What leaving a field edited in place saves (TEAM-195, `web/src/components/ui/inline-edit.tsx`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import './render.ts';

const { textToSave } = await import('../src/components/ui/inline-edit.tsx');

test('what the person changed is saved, also over a change made elsewhere meanwhile', () => {
  assert.equal(textToSave({ text: ' New title ', from: 'Title' }, 'Title'), 'New title');
  assert.equal(textToSave({ text: 'New title', from: 'Title' }, 'Title from elsewhere'), 'New title');
});

test('a field opened and left does not put the old text back over a change made elsewhere', () => {
  assert.equal(textToSave({ text: 'Title', from: 'Title' }, 'Title from elsewhere'), null);
});

test('nothing is saved without a text, or when it is there already', () => {
  assert.equal(textToSave({ text: '  ', from: 'Title' }, 'Title'), null);
  assert.equal(textToSave({ text: 'Same idea', from: 'Title' }, 'Same idea'), null);
});
