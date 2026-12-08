// How the board orders cards when sorted, and what a drag does while it is sorted (`web/src/views/board-sort.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { IssueRow } from '../src/bindings/IssueRow.ts';
import { BOARD_ORDER, moveBody, movedRow, placeInColumn, readSort, sortIssues, type BoardSort } from '../src/views/board-sort.ts';

let nextId = 1;

function issue(key: string, fields: Partial<IssueRow> = {}): IssueRow {
  const id = nextId++;

  return {
    id,
    key,
    projectId: 1,
    projectKey: 'WEB',
    number: id,
    summary: key,
    typeId: 1,
    statusId: 1,
    priority: 3,
    assigneeId: null,
    reporterId: null,
    parentId: null,
    parentKey: null,
    parentSummary: null,
    sprintId: null,
    versionId: null,
    points: null,
    dueDate: null,
    labels: [],
    componentIds: [],
    rank: `r${key}`,
    createdAt: '2026-01-01T00:00:00.000Z',
    updatedAt: '2026-01-01T00:00:00.000Z',
    resolvedAt: null,
    subtasks: { done: 0, total: 0 },
    commentCount: 0,
    ext: {},
    ...fields,
  } as IssueRow;
}

const keys = (issues: IssueRow[]) => issues.map((each) => each.key);
const by = (key: BoardSort['key'], direction: BoardSort['direction']): BoardSort => ({ key, direction });

test('the board order keeps the cards as the server sent them', () => {
  const issues = [issue('B', { rank: 'b' }), issue('A', { rank: 'a' })];

  assert.equal(sortIssues(issues, BOARD_ORDER), issues);
});

test('created date sorts both ways', () => {
  const issues = [
    issue('MID', { createdAt: '2026-02-01T00:00:00.000Z' }),
    issue('OLD', { createdAt: '2026-01-01T00:00:00.000Z' }),
    issue('NEW', { createdAt: '2026-03-01T00:00:00.000Z' }),
  ];

  assert.deepEqual(keys(sortIssues(issues, by('created', 'asc'))), ['OLD', 'MID', 'NEW']);
  assert.deepEqual(keys(sortIssues(issues, by('created', 'desc'))), ['NEW', 'MID', 'OLD']);
});

test('timestamps compare as instants, not as text', () => {
  // As text, ":00.500Z" sorts before ":00Z"; as time it is later.
  // The ranks put LATER first, so only the updated dates can give this order.
  const issues = [
    issue('LATER', { updatedAt: '2026-01-01T10:00:00.500Z', rank: 'a' }),
    issue('EARLIER', { updatedAt: '2026-01-01T10:00:00Z', rank: 'b' }),
  ];

  assert.deepEqual(keys(sortIssues(issues, by('updated', 'asc'))), ['EARLIER', 'LATER']);
  assert.deepEqual(keys(sortIssues(issues, by('updated', 'desc'))), ['LATER', 'EARLIER']);
});

test('issues that are not resolved go last in either direction', () => {
  const issues = [
    issue('OPEN', { resolvedAt: null, rank: 'a' }),
    issue('FIRST', { resolvedAt: '2026-01-01T00:00:00.000Z', rank: 'b' }),
    issue('SECOND', { resolvedAt: '2026-01-02T00:00:00.000Z', rank: 'c' }),
  ];

  assert.deepEqual(keys(sortIssues(issues, by('resolved', 'asc'))), ['FIRST', 'SECOND', 'OPEN']);
  assert.deepEqual(keys(sortIssues(issues, by('resolved', 'desc'))), ['SECOND', 'FIRST', 'OPEN']);
});

test('issues without a due date go last in either direction, and a date-only due date sorts', () => {
  const issues = [issue('NONE'), issue('LATE', { dueDate: '2026-05-20' }), issue('SOON', { dueDate: '2026-05-02' })];

  assert.deepEqual(keys(sortIssues(issues, by('due', 'asc'))), ['SOON', 'LATE', 'NONE']);
  assert.deepEqual(keys(sortIssues(issues, by('due', 'desc'))), ['LATE', 'SOON', 'NONE']);
});

test('descending priority puts priority 1 (the highest) first', () => {
  const issues = [issue('LOW', { priority: 5 }), issue('HIGH', { priority: 1 }), issue('MID', { priority: 3 })];

  assert.deepEqual(keys(sortIssues(issues, by('priority', 'desc'))), ['HIGH', 'MID', 'LOW']);
  assert.deepEqual(keys(sortIssues(issues, by('priority', 'asc'))), ['LOW', 'MID', 'HIGH']);
});

test('the rank breaks ties, ascending whichever the direction, and among the missing too', () => {
  const day = '2026-01-01T00:00:00.000Z';
  const issues = [issue('THIRD', { rank: 'c', createdAt: day }), issue('FIRST', { rank: 'a', createdAt: day }), issue('SECOND', { rank: 'b', createdAt: day })];

  assert.deepEqual(keys(sortIssues(issues, by('created', 'asc'))), ['FIRST', 'SECOND', 'THIRD']);
  assert.deepEqual(keys(sortIssues(issues, by('created', 'desc'))), ['FIRST', 'SECOND', 'THIRD']);
  assert.deepEqual(keys(sortIssues(issues, by('resolved', 'desc'))), ['FIRST', 'SECOND', 'THIRD']);
});

test('the rank compares byte by byte like the server, not by locale', () => {
  // localeCompare puts "a" before "B"; SQLite's binary order puts "B" (0x42) first.
  const issues = [issue('LOWER', { rank: 'a' }), issue('UPPER', { rank: 'B' })];

  assert.deepEqual(keys(sortIssues(issues, by('priority', 'desc'))), ['UPPER', 'LOWER']);
});

test('sorting does not change the list it was given', () => {
  const issues = [issue('B', { priority: 5 }), issue('A', { priority: 1 })];

  sortIssues(issues, by('priority', 'desc'));
  assert.deepEqual(keys(issues), ['B', 'A']);
});

test('a stored sort is checked, and anything unknown is the board order', () => {
  assert.deepEqual(readSort({ key: 'resolved', direction: 'asc' }), { key: 'resolved', direction: 'asc' });
  assert.deepEqual(readSort({ key: 'created', direction: 'sideways' }), { key: 'created', direction: 'desc' });
  assert.deepEqual(readSort({ key: 'colour', direction: 'asc' }), BOARD_ORDER);
  assert.deepEqual(readSort('created'), BOARD_ORDER);
  assert.deepEqual(readSort(null), BOARD_ORDER);
});

test('in board order a drop sends the neighbours, so the card is reordered', () => {
  const spot = { afterKey: 'WEB-1', beforeKey: 'WEB-2' };

  assert.deepEqual(moveBody(BOARD_ORDER, 1, 2, spot), { statusId: 2, afterKey: 'WEB-1', beforeKey: 'WEB-2' });
  assert.deepEqual(moveBody(BOARD_ORDER, 1, 1, spot), { statusId: undefined, afterKey: 'WEB-1', beforeKey: 'WEB-2' });
});

test('while sorted a drop to another column sends only the status, never the neighbours', () => {
  const body = moveBody(by('created', 'desc'), 1, 2, { afterKey: 'WEB-1', beforeKey: 'WEB-2' });

  assert.deepEqual(body, { statusId: 2 });
  assert.equal(body !== null && 'afterKey' in body, false);
  assert.equal(body !== null && 'beforeKey' in body, false);
});

test('while sorted a drop in the same column moves nothing', () => {
  assert.equal(moveBody(by('due', 'asc'), 3, 3, { afterKey: 'WEB-1', beforeKey: null }), null);
});

test('in board order the moved card lands where it was dropped', () => {
  const column = [issue('A', { rank: 'a' }), issue('C', { rank: 'c' })];
  const moved = issue('Z', { rank: 'z' });

  assert.deepEqual(keys(placeInColumn(column, moved, 'C', BOARD_ORDER)), ['A', 'Z', 'C']);
  assert.deepEqual(keys(placeInColumn(column, moved, null, BOARD_ORDER)), ['A', 'C', 'Z']);
});

test('while sorted the moved card goes to its rank place, not to the drop spot', () => {
  const column = [issue('A', { rank: 'a' }), issue('C', { rank: 'c' })];
  const moved = issue('B', { rank: 'b' });

  assert.deepEqual(keys(placeInColumn(column, moved, null, by('created', 'desc'))), ['A', 'B', 'C']);
  assert.deepEqual(keys(placeInColumn(column, moved, 'A', by('created', 'desc'))), ['A', 'B', 'C']);
});

test('the moved row is updated now, and resolved by the category it enters', () => {
  const now = '2026-06-01T12:00:00.000Z';
  const open = issue('OPEN', { statusId: 1 });
  const done = issue('DONE', { statusId: 3, resolvedAt: '2026-05-01T00:00:00.000Z' });

  assert.deepEqual(
    [movedRow(open, 3, null, true, now).resolvedAt, movedRow(open, 3, null, true, now).updatedAt],
    [now, now],
  );
  assert.equal(movedRow(done, 1, null, false, now).resolvedAt, null);
  // The server stamps a new resolved date on any new done status, also coming from another one.
  assert.equal(movedRow(done, 4, null, true, now).resolvedAt, now);
  assert.equal(movedRow(open, 1, null, false, now).updatedAt, open.updatedAt);
  assert.equal(movedRow(open, 1, 7, false, now).assigneeId, 7);
  assert.equal(movedRow(open, 1, 7, false, now).updatedAt, now);
});

test('a move that keeps the status keeps the resolved date', () => {
  const now = '2026-06-01T12:00:00.000Z';
  const done = issue('DONE', { statusId: 3, resolvedAt: '2026-05-01T00:00:00.000Z' });
  const moved = movedRow(done, 3, 7, true, now);

  assert.deepEqual([moved.resolvedAt, moved.updatedAt], ['2026-05-01T00:00:00.000Z', now]);
});
