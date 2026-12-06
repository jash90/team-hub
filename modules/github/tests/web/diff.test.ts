// Reading GitHub's per-file patches (`modules/github/web/diff.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { initiallyOpen, OPEN_FILE_LINES, OPEN_LINES, parsePatch } from '../../web/diff.ts';

test('lines are numbered on the side they exist on, from the hunk header', () => {
  const lines = parsePatch('@@ -10,3 +10,4 @@ fn read() {\n context\n-old\n+new\n+more\n\\ No newline at end of file');

  assert.deepEqual(lines, [
    { kind: 'hunk', text: '@@ -10,3 +10,4 @@ fn read() {' },
    { kind: 'context', text: 'context', oldLine: 10, newLine: 10 },
    { kind: 'del', text: 'old', oldLine: 11 },
    { kind: 'add', text: 'new', newLine: 11 },
    { kind: 'add', text: 'more', newLine: 12 },
    { kind: 'note', text: 'No newline at end of file' },
  ]);
});

test('a second hunk starts its own numbering, and a one-line hunk has no count', () => {
  const lines = parsePatch('@@ -1 +1 @@\n-a\n+b\n@@ -40,2 +40,2 @@\n x\n-y');

  assert.deepEqual(
    lines.filter((line) => line.kind !== 'hunk'),
    [
      { kind: 'del', text: 'a', oldLine: 1 },
      { kind: 'add', text: 'b', newLine: 1 },
      { kind: 'context', text: 'x', oldLine: 40, newLine: 40 },
      { kind: 'del', text: 'y', oldLine: 41 },
    ],
  );
});

test('an empty context line keeps its place and text before any header is skipped', () => {
  assert.deepEqual(parsePatch('stray\n@@ -1,2 +1,2 @@\n \n a'), [
    { kind: 'hunk', text: '@@ -1,2 +1,2 @@' },
    { kind: 'context', text: '', oldLine: 1, newLine: 1 },
    { kind: 'context', text: 'a', oldLine: 2, newLine: 2 },
  ]);
  assert.deepEqual(parsePatch(''), []);
});

test('files open while they fit; a big one or one without a diff starts folded', () => {
  const file = (path: string, lines: number, patch: string | null = '@@') => ({ path, additions: lines, deletions: 0, patch });
  const open = initiallyOpen([
    file('small', 10),
    file('huge', OPEN_FILE_LINES + 1),
    file('binary', 0, null),
    file('a', OPEN_FILE_LINES),
    file('b', OPEN_FILE_LINES),
    file('c', OPEN_FILE_LINES),
    file('over', OPEN_LINES - 10 - 3 * OPEN_FILE_LINES + 1),
    file('fits', OPEN_LINES - 10 - 3 * OPEN_FILE_LINES),
  ]);

  assert.deepEqual([...open], ['small', 'a', 'b', 'c', 'fits']);
});
