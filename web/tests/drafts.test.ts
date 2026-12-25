// Texts kept while somebody looks at another page (TEAM-205, `web/src/drafts.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

const page = new EventTarget();
Object.assign(globalThis, { window: page });

const { keepDraft, keptDraft } = await import('../src/drafts.ts');

/** Whether the browser asks before it loads the page anew or closes it. */
const asks = () => !page.dispatchEvent(new Event('beforeunload', { cancelable: true }));

test('a draft stays under its key until it is let go, also an empty one', () => {
  keepDraft('comment:1', 'Almost done');
  keepDraft('comment:2', '');

  assert.equal(keptDraft('comment:1'), 'Almost done');
  assert.equal(keptDraft('comment:2'), '', 'somebody removed the whole text and has not saved yet');
  assert.equal(keptDraft('comment:3'), null);

  keepDraft('comment:1', null);
  assert.equal(keptDraft('comment:1'), null);
  assert.equal(keptDraft('comment:2'), '');
  keepDraft('comment:2', null);
});

test('the browser asks before the page goes only while there is something to lose', () => {
  assert.equal(asks(), false);

  keepDraft('comment:1', 'a');
  keepDraft('comment:1', 'ab');
  keepDraft('wiki:1', { body: 'b' });
  assert.equal(asks(), true);

  keepDraft('comment:1', null);
  assert.equal(asks(), true);

  keepDraft('wiki:1', null);
  assert.equal(asks(), false);
});
