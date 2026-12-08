// The type the Create issue dialog starts on (`web/src/views/default-type.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { IssueType } from '../src/bindings/IssueType.ts';
import { defaultTypeId } from '../src/views/default-type.ts';

function types(...list: [string, IssueType['level']][]): IssueType[] {
  return list.map(([name, level], position) => ({ id: position + 1, projectId: 1, name, level, icon: 'task', position }));
}

test('a new issue starts as a Task, in English or in Polish, wherever the type is', () => {
  assert.equal(defaultTypeId(types(['Epic', 'epic'], ['Story', 'standard'], ['Task', 'standard'], ['Subtask', 'subtask']), false), 3);
  // A support or marketing template in Polish puts another standard type first.
  assert.equal(defaultTypeId(types(['Epik', 'epic'], ['Zgłoszenie', 'standard'], ['Błąd', 'standard'], ['Zadanie', 'standard']), false), 4);
});

test('without a Task the first standard type, and under a parent the first subtask type', () => {
  assert.equal(defaultTypeId(types(['Epic', 'epic'], ['Story', 'standard'], ['Chore', 'standard']), false), 2);
  assert.equal(defaultTypeId(types(['Zadanie', 'standard'], ['Podzadanie', 'subtask']), true), 2);
  assert.equal(defaultTypeId(types(['Epic', 'epic']), false), null);
});
