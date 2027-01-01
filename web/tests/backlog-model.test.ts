import assert from 'node:assert/strict';
import test from 'node:test';
import { suggestKey } from '../src/suggest-key.ts';
import { backlogRows, planMove, NO_EPIC } from '../src/views/backlog/model.ts';

const row = { key: 'A', sprintId: 7, points: null, statusId: 1, parentKey: null, labels: [], summary: 'Test', assigneeId: null };
const other = { ...row, key: 'B', points: 2 };
const spot = { zone: 'backlog', beforeKey: 'B', afterKey: null };

test('moves keep the original snapshot, preserve kanban sprints and send only changed fields', () => {
  const kanban = { board: [row], backlog: [other], sprints: [] };
  const { next, request } = planMove(kanban, row, spot);
  assert.deepEqual(next.backlog, [row, other]);
  assert.deepEqual(next.board, []);
  assert.deepEqual(kanban.board, [row]);
  assert.deepEqual(request, { onBoard: false, sprintId: undefined, beforeKey: 'B', afterKey: null });
  const scrum = { board: null, backlog: [other], sprints: [{ sprint: { id: 7 }, issues: [row] }] };
  const moved = planMove(scrum, row, spot);
  assert.equal(moved.request.sprintId, null);
  assert.deepEqual(moved.next.sprints[0].issues, []);
  assert.equal(moved.next.backlog[0].sprintId, null);
  assert.deepEqual(planMove(moved.next, moved.next.backlog[0], { ...spot, zone: '7' }).next, scrum);
});

test('readiness counts retain other gaps while the active gap narrows the rows', () => {
  const project = { statuses: [{ id: 2, category: 'done' }] };
  const all = [row, other, { ...row, key: 'C', statusId: 2 }, { ...row, key: 'D', parentKey: 'EPIC' }];
  const filter = { text: 'test', assignees: [], unassigned: false };
  const result = backlogRows(project, all, filter, NO_EPIC, 'estimate', true);
  assert.equal(result.scope.length, 3);
  assert.deepEqual(all.filter(result.shows), [row]);
  assert.deepEqual(all.filter(backlogRows(project, all, filter, null, null, true).shows), all);
});

test('project and space keys normalize accents while retaining distinct limits', () => {
  for (const [kind, single, many] of [['project', 'LODZ', 'ABCDEF'], ['space', 'LODZK', 'ABCDEFGH']] as const) {
    assert.equal(suggestKey('Łódzkie', kind), single);
    assert.equal(suggestKey('7 a b c d e f g h i', kind), many);
    assert.equal(suggestKey('123', kind), '');
    assert.equal(suggestKey('---', kind), '');
  }
});
