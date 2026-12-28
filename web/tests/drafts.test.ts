// Texts kept while somebody looks at another page (TEAM-205, `web/src/drafts.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

const answers: boolean[] = [];
const page = Object.assign(new EventTarget(), { confirm: () => answers.shift() ?? assert.fail('asked without a reason') });
Object.assign(globalThis, { window: page, document: { documentElement: {} } });

const { changeSession, keepDraft, keptDraft } = await import('../src/drafts.ts');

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

test('signing out and going to another organization ask before the request, and only once', async () => {
  let sent = 0;
  const send = async () => void (sent += 1);

  assert.equal(await changeSession(send), true, 'nothing is lost, so nothing is asked');
  assert.equal(sent, 1);

  keepDraft('comment:1', 'a');
  answers.push(false);
  assert.equal(await changeSession(send), false);
  assert.equal(sent, 1, 'the session is as it was, so the text can still be sent');
  assert.equal(keptDraft('comment:1'), 'a');

  answers.push(true);
  await assert.rejects(changeSession(() => Promise.reject(new Error('offline'))));
  assert.equal(keptDraft('comment:1'), 'a', 'a refused request leaves the page and its texts');
  assert.equal(asks(), true);

  answers.push(true);
  assert.equal(await changeSession(send), true);
  assert.equal(sent, 2);
  assert.equal(asks(), false, 'the browser does not ask a second time');
});
