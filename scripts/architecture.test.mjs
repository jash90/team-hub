import assert from 'node:assert/strict';
import { test } from 'node:test';
import { duplicates } from './architecture.mjs';

const lines = Array.from({ length: 18 }, (_, i) => 'call' + i + '()');

test('one diagnostic per copied block, with source lines despite indentation and comments', () => {
  assert.deepEqual(duplicates([['a.ts', lines.join('\n')], ['b.ts', '\n// header\n  ' + lines.join('\n  ')]]), ['b.ts:3 repeats a.ts:1']);
});

test('short idioms and repetition within a single file are ignored', () => {
  assert.deepEqual(duplicates([['a.rs', [...lines, ...lines].join('\n')], ['b.rs', lines.slice(0, 14).join('\n')]]), []);
});
