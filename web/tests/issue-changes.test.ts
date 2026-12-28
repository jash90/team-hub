// Which changes load the page of an issue again (TEAM-195, `web/src/views/issue/changes.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { touchesIssue } from '../src/views/issue/changes.ts';

const issue = {
  id: 12,
  key: 'WEB-12',
  projectId: 1,
  parentId: 10,
  parentKey: 'WEB-10',
  children: [{ id: 13, key: 'WEB-13' }],
  // Linked across projects.
  links: [{ id: 1, issue: { id: 40, key: 'API-4', projectId: 2 } }],
} as never;

const touches = (kind: string, projectId: number | null, issueId: number | null = null, payload: Record<string, unknown> = {}) =>
  touchesIssue({ id: 1, at: '', actorId: null, kind, projectId, issueId, payload }, issue);

test('the issue, its parent, its subtasks and the issues linked to it', () => {
  assert.equal(touches('comment.created', 1, 12), true);
  assert.equal(touches('issue.updated', 1, 10), true);
  assert.equal(touches('issue.transitioned', 1, 13), true);
  assert.equal(touches('issue.transitioned', 2, 40), true);
  assert.equal(touches('issue.transitioned', 1, 99), false);
  assert.equal(touches('issue.updated', 1, 99, { key: 'WEB-99', fields: ['summary'] }), false);
});

test('one of them deleted, which only its key says', () => {
  for (const key of ['WEB-12', 'WEB-10', 'WEB-13']) {
    assert.equal(touches('issue.deleted', 1, null, { key }), true, key);
  }

  assert.equal(touches('issue.deleted', 2, null, { key: 'API-4' }), true);
  assert.equal(touches('issue.deleted', 1, null, { key: 'WEB-99' }), false);
});

test('an issue that may have become a subtask or stopped being one', () => {
  assert.equal(touches('issue.created', 1, 99), true);
  assert.equal(touches('issue.updated', 1, 99, { fields: ['summary', 'parent'] }), true);
  assert.equal(touches('jira.issue', 1, 99), true);
  assert.equal(touches('issue.created', 2, 99), false, 'subtasks are of the same project');
});

test('changes of many issues at once name none of them: those of the project count', () => {
  for (const kind of ['sprint.completed', 'sprint.deleted', 'version.released', 'version.deleted', 'project.updated', 'github.synced']) {
    assert.equal(touches(kind, 1), true, kind);
    assert.equal(touches(kind, 2), false, `${kind} of another project`);
  }

  assert.equal(touches('instance.modules', null), true);
  assert.equal(touches('project.deleted', null), true);
  assert.equal(touches('org.renamed', null), false);
  // A project's key, not an issue's.
  assert.equal(touches('issue.placed', 1, null, { key: 'WEB' }), false);
});
