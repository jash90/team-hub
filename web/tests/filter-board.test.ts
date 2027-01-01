import test from 'node:test';
import assert from 'node:assert/strict';
import { groupResults, transitionTargets } from '../src/views/search/columns.ts';

test('independent workflows map to the same categories without dropping unrecognized statuses', () => {
  const projects = new Map([[1, { statuses: [{ id: 11, category: 'done' }] }], [2, { statuses: [{ id: 22, category: 'done' }] }]]);
  const rows = [{ projectId: 1, statusId: 11 }, { projectId: 2, statusId: 22 }, { projectId: 2, statusId: 11 }];
  const columns = groupResults(rows, projects);
  assert.deepEqual(columns.done, rows.slice(0, 2));
  assert.deepEqual(columns.unknown, [rows[2]]);
});

test('a strict workflow offers global and source-specific targets only', () => {
  const transitions = [null, 1, 2].map((fromStatusId, toStatusId) => ({ fromStatusId, toStatusId }));
  assert.deepEqual(transitionTargets({ strictWorkflow: true, transitions }, 1), [0, 1]);
  assert.equal(transitionTargets({ strictWorkflow: false, transitions }, 1), undefined);
});
