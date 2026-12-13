// Storage nodes as the operator's Storage tab sets them, and why a recording on one that cannot be
// reached does not play (`modules/e2e/web/storage-nodes.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { STATUS_TEXT, assignment, choiceOf, statusTone, unreachableNode } from '../../web/storage-nodes.ts';

const { polish } = await import('../../web/pl.ts');
const { polish: agentsPolish } = await import('../../../agents/web/pl.ts');

test('an organization follows the default, keeps its recordings here, or sends them to a node', () => {
  assert.equal(choiceOf({ ownChoice: false, nodeId: null }), 'default');
  assert.equal(choiceOf({ ownChoice: false, nodeId: 3 }), 'default');
  assert.equal(choiceOf({ ownChoice: true, nodeId: null }), 'local');
  assert.equal(choiceOf({ ownChoice: true, nodeId: 3 }), 'node:3');

  assert.deepEqual(assignment('default'), { followDefault: true, nodeId: null });
  assert.deepEqual(assignment('local'), { followDefault: false, nodeId: null });
  assert.deepEqual(assignment('node:12'), { followDefault: false, nodeId: 12 });
});

test('a node whose host key changed is the one shown in red', () => {
  assert.equal(statusTone('ok'), 'green');
  assert.equal(statusTone('failing'), 'amber');
  assert.equal(statusTone('host_key_changed'), 'red');
  assert.equal(statusTone('disabled'), 'neutral');
  assert.equal(statusTone('unchecked'), 'neutral');
});

test('only a 503 about a storage node explains why a recording does not play', () => {
  const unreachable = { error: { code: 'storage_node_unreachable', message: 'The recording is on storage node storage-1, which cannot be reached now' } };

  assert.equal(unreachableNode(503, unreachable), unreachable.error.message);
  assert.equal(unreachableNode(404, unreachable), null);
  assert.equal(unreachableNode(503, { error: { code: 'other', message: 'Down' } }), null);
  assert.equal(unreachableNode(503, 'Service Unavailable'), null);
  assert.equal(unreachableNode(503, null), null);
});

test('the status of a node reads in Polish as this module means it, whatever another module means by the same words', () => {
  // One Polish table serves every module: a word another module also translates gets one meaning.
  for (const text of Object.values(STATUS_TEXT)) {
    assert.ok(polish[text], text);
    assert.ok(agentsPolish[text] === undefined || agentsPolish[text] === polish[text], text);
  }
});
