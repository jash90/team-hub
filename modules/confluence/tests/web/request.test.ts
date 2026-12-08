// What an import from Confluence asks the server for (`modules/confluence/web/request.ts`), and
// what letting go of Confluence says when it is refused, in Polish.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { importRequest, opensAtOnce, suggestedKey, whileBusy } from '../../web/request.ts';

const translator = serverTranslator(exact, patterns);
const translate = (text: string) => translator.translate(text);

test('the settings page sends no mode, so the space stays a mirror as before', () => {
  const body = importRequest('DOC', 'DOCS', null, { rootPageId: ' 42 ', exclude: ['Drafts'] });

  assert.deepEqual(body, { spaceKey: 'DOC', targetSpaceKey: 'DOCS', rootPageId: '42', exclude: ['Drafts'] });
  assert.ok(!('mode' in body));
  assert.ok(!('rootPageId' in importRequest('DOC', 'DOC', null, { rootPageId: '  ' })));
});

test('the New space dialog says whether the space is copied once or kept in sync', () => {
  assert.deepEqual(importRequest('DOC', 'DOC', 'copy'), { spaceKey: 'DOC', targetSpaceKey: 'DOC', mode: 'copy' });
  assert.equal(importRequest('DOC', 'NOTES', 'sync').mode, 'sync');
});

test('a new space is keyed after the Confluence space when that can be a key here', () => {
  assert.equal(suggestedKey('doc'), 'DOC');
  assert.equal(suggestedKey('~ada'), '');
  assert.equal(suggestedKey('1TEAM'), '');
  assert.equal(suggestedKey(null), '');
});

test('a new space opens at once unless the copy left pages out', () => {
  const failure = { title: 'Guide', reason: 'Confluence sent no body for this page' };

  assert.equal(opensAtOnce({ failed: [], tie: 'released' }), true);
  assert.equal(opensAtOnce({ failed: [], tie: 'two_way' }), true);
  assert.equal(opensAtOnce({ failed: [failure], tie: 'kept' }), false);
  assert.equal(opensAtOnce({ failed: [failure], tie: 'two_way' }), false);
});

test('letting go of Confluence says in Polish why it is refused, with the reason inside translated too', () => {
  const conflict = 'The page was changed in Confluence after the version these edits started from; neither side was overwritten';
  const held = translate(
    `Pages whose edits Confluence did not take: 2 (Home among them: ${conflict}). Put them right and sync the space, or detach those pages, before letting go of Confluence`,
  );

  assert.match(held, /^Strony ze zmianami, których Confluence nie przyjęło: 2 \(w tym Home: Strona została zmieniona w Confluence po wersji/);
  assert.equal(
    translate('Pages with edits not sent to Confluence yet: 1 (Guide among them). Sync the space, or detach those pages, before letting go of Confluence'),
    'Strony ze zmianami jeszcze niewysłanymi do Confluence: 1 (w tym Guide). Zsynchronizuj przestrzeń albo odłącz te strony, zanim zerwiesz powiązanie z Confluence',
  );
  assert.match(translate('The space DOC is being synced with Confluence; let go of Confluence once that is done'), /^Przestrzeń DOC jest właśnie synchronizowana/);
  assert.match(translate('Someone is letting go of Confluence for the space DOC; try again once that is done'), /^Ktoś właśnie zrywa powiązanie przestrzeni DOC/);
});

test('with two-way sync off, the refusal says to switch it on before syncing', () => {
  const conflict = 'The page was changed in Confluence after the version these edits started from; neither side was overwritten';

  assert.match(
    translate(
      `Pages whose edits Confluence did not take: 1 (Guide among them: ${conflict}). Put them right, switch two-way sync on and sync the space, or detach those pages, before letting go of Confluence`,
    ),
    /^Strony ze zmianami, których Confluence nie przyjęło: 1 \(w tym Guide: Strona została zmieniona w Confluence.*Popraw je, włącz synchronizację w obie strony/,
  );
  assert.equal(
    translate('Pages with edits not sent to Confluence yet: 1 (Guide among them). Switch two-way sync on and sync the space, or detach those pages, before letting go of Confluence'),
    'Strony ze zmianami jeszcze niewysłanymi do Confluence: 1 (w tym Guide). Włącz synchronizację w obie strony i zsynchronizuj przestrzeń albo odłącz te strony, zanim zerwiesz powiązanie z Confluence',
  );
});

test('an import from the New space dialog says it is at work until it ends, however it ends', async () => {
  const told: boolean[] = [];
  const busy = (running: boolean) => told.push(running);

  assert.equal(await whileBusy(busy, async () => {
    assert.deepEqual(told, [true], 'busy before the request goes');
    return 'report';
  }), 'report');
  assert.deepEqual(told, [true, false]);

  await assert.rejects(whileBusy(busy, () => Promise.reject(new Error('lost'))));
  assert.deepEqual(told, [true, false, true, false]);
});

// The screens cannot run under `node --test` (the module needs a session and a server), so how the
// New space dialog's lock reaches the import is read from their source.
test('the way from Confluence tells the New space dialog while its import runs', () => {
  const source = readFileSync(new URL('../../web/index.tsx', import.meta.url), 'utf8').replace(/\s+/g, ' ');

  assert.match(source, /render: \(\{ onClose, onBusy \}\) => <NewFromConfluence onClose=\{onClose\} onBusy=\{onBusy\} \/>/);
  assert.match(source, /<NewFromConfluenceSpace onClose=\{onClose\} onBusy=\{onBusy\} \/>/);
  assert.match(source, /function busy\(value: boolean\): void \{ setRunning\(value\); onBusy\(value\); \}/);
  assert.match(source, /await whileBusy\(busy, /);
});
