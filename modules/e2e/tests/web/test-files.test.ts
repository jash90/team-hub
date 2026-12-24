// Test files of a project (`modules/e2e/web/test-files.ts`, `test-files.tsx`), TEAM-89: the list of
// Project settings → Tests, how several files go up one after another, and the Polish of it all.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { render } from '../../../../web/tests/render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined, location: { reload: () => undefined } });

const { deleteBlocked, expectation, testFileEvent, testFilePath, testFilesPath, uploadAll, usage } = await import('../../web/test-files.ts');
const { FileRow, TestFiles } = await import('../../web/test-files.tsx');
const { SessionProvider } = await import('../../../../web/src/session.tsx');
const { createElement: h } = await import('react');
const { polish } = await import('../../web/pl.ts');

test('the paths of the test files are the module’s, with the project key encoded', () => {
  assert.equal(testFilesPath('WEB'), '/api/m/e2e/projects/WEB/test-files');
  assert.equal(testFilesPath('A B'), '/api/m/e2e/projects/A%20B/test-files');
  assert.equal(testFilePath(7), '/api/m/e2e/test-files/7');
});

test('a file used by scenario steps says how many and cannot be deleted; an unused one can', () => {
  assert.deepEqual(usage({ usedBy: 2 }), ['used in {count} steps', { count: 2 }]);
  assert.deepEqual(usage({ usedBy: 1 }), ['used in 1 step', {}]);
  assert.deepEqual(usage({ usedBy: 0 }), ['not used by any step', {}]);
  assert.deepEqual(deleteBlocked({ usedBy: 2 }), ['Used by {count} scenario steps: take it out of them before deleting it', { count: 2 }]);
  assert.deepEqual(deleteBlocked({ usedBy: 1 }), ['Used by 1 scenario step: take it out of that step before deleting it', {}]);
  assert.equal(deleteBlocked({ usedBy: 0 }), null);
  // A file a scenario expects as its result (TEAM-89) is not deleted either, and says so.
  assert.deepEqual(expectation({ expectedBy: 2 }), ['expected result of {count} scenarios', { count: 2 }]);
  assert.deepEqual(expectation({ expectedBy: 1 }), ['expected result of 1 scenario', {}]);
  assert.equal(expectation({ expectedBy: 0 }), null);
  assert.deepEqual(deleteBlocked({ usedBy: 0, expectedBy: 2 }), ['The expected result of {count} scenarios: take it out of them before deleting it', { count: 2 }]);
  assert.deepEqual(deleteBlocked({ usedBy: 1, expectedBy: 1 })?.[0], 'Used by 1 scenario step: take it out of that step before deleting it');
});

test('the list reads again when a file of the project is uploaded or deleted, and only then', () => {
  const live = testFileEvent(1);
  assert.equal(live({ projectId: 1, kind: 'e2e.test_file' }), true);
  assert.equal(live({ projectId: 2, kind: 'e2e.test_file' }), false);
  assert.equal(live({ projectId: 1, kind: 'e2e.library' }), false);
});

test('files go up one after another; one too large is not sent, one refused does not stop the others', async () => {
  const sent: number[] = [];
  const files = [
    { name: 'faktura.pdf', size: 10 },
    { name: 'huge.zip', size: 26 },
    { name: 'taken.csv', size: 3 },
    { name: 'orders.csv', size: 4 },
  ];
  const done = await uploadAll(
    files,
    25,
    async (index) => {
      sent.push(index);

      if (files[index].name === 'taken.csv') {
        throw new Error('The project has a test file named taken.csv already');
      }
    },
    (name) => `${name} is too large`,
    (error) => (error as Error).message,
  );

  assert.deepEqual(sent, [0, 2, 3], 'the file too large is never sent');
  assert.equal(done.uploaded, 2);
  assert.deepEqual(done.problems, [
    { name: 'huge.zip', message: 'huge.zip is too large' },
    { name: 'taken.csv', message: 'The project has a test file named taken.csv already' },
  ]);
});

test('a file is listed with its download link and what it is; one a step uses cannot be deleted, and says why', () => {
  const file = { id: 7, name: 'faktura "1".pdf', mime: 'application/pdf', size: 2048, sha256: 'ab', uploadedBy: 'Daria Dev', createdAt: '2026-12-09T10:00:00Z', usedBy: 2 };
  const used = render(h(FileRow, { file, canEdit: true, onDelete: () => undefined }));

  assert.match(used, /<a class="e2e-test-file-name" href="\/api\/m\/e2e\/test-files\/7" download="faktura &quot;1&quot;.pdf">faktura &quot;1&quot;.pdf<\/a>/);
  assert.match(used, /2\u00a0KB · Daria Dev · .* · used in 2 steps/);
  assert.match(used, /title="Used by 2 scenario steps: take it out of them before deleting it"/);
  assert.match(used, /<button[^>]*disabled=""[^>]*aria-label="Delete “faktura &quot;1&quot;.pdf”"|<button[^>]*aria-label="Delete “faktura &quot;1&quot;.pdf”"[^>]*disabled=""/);

  const unused = render(h(FileRow, { file: { ...file, usedBy: 0 }, canEdit: true, onDelete: () => undefined }));
  assert.match(unused, /not used by any step/);
  assert.doesNotMatch(unused, /disabled=""/);
  assert.doesNotMatch(unused, /title="Used by/);

  // One a scenario expects as its result says so, and cannot be deleted.
  const expected = render(h(FileRow, { file: { ...file, usedBy: 0, expectedBy: 1 }, canEdit: true, onDelete: () => undefined }));
  assert.match(expected, /not used by any step · expected result of 1 scenario</);
  assert.match(expected, /title="The expected result of 1 scenario: take it out of that scenario before deleting it"/);

  // Who only reads the project downloads it, and is offered nothing to delete.
  assert.doesNotMatch(render(h(FileRow, { file, canEdit: false, onDelete: () => undefined })), /<button/);
});

test('the section shows nothing it has not loaded, and every phrase of it has its Polish', () => {
  const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [] } as never;
  const html = render(h(SessionProvider, { boot, refresh: async () => undefined }, h(TestFiles, { project: { id: 1, key: 'WEB', role: 'member' } as never })));
  assert.match(html, /Test files/);

  const read = (file: string) => readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8');
  const phrases = [...read('test-files.tsx').matchAll(/\bt\('((?:[^'\\]|\\.)*)'/g)].map((match) => match[1].replace(/\\'/g, "'"));
  const helpers = [...read('test-files.ts').matchAll(/\['((?:[^'\\]|\\.)*)', \{/g)].map((match) => match[1]);
  const core = readFileSync(new URL('../../../../web/src/i18n/pl.ts', import.meta.url), 'utf8');
  const elsewhere = ['Delete'];

  assert.ok(phrases.length > 8 && helpers.length >= 3, `${phrases.length} ${helpers.length}`);
  assert.deepEqual(
    [...new Set([...phrases, ...helpers])].filter((phrase) => !elsewhere.includes(phrase) && !(phrase in polish) && !core.includes(`'${phrase.replace(/'/g, "\\'")}':`)),
    [],
  );

  const styles = read('styles.css');
  const used = [...new Set([...read('test-files.tsx').matchAll(/\be2e-test-file[a-z-]*/g)].map((match) => match[0]))];
  assert.ok(used.length >= 3);
  assert.deepEqual(
    used.filter((name) => !new RegExp(`\\.${name}\\b`).test(styles)),
    [],
  );
});

test('what the server and the runner say of test files reads in Polish', () => {
  const pl = serverTranslator(exact, patterns);

  assert.equal(pl.translate('Test file not found'), 'Nie znaleziono: plik testowy');
  assert.equal(pl.translate('A test file can be at most 25 MB'), 'Plik testowy może mieć najwyżej 25 MB');
  assert.equal(
    pl.translate('The project has a test file named faktura.pdf already: delete it first, or upload this one under another name'),
    'Projekt ma już plik testowy o nazwie faktura.pdf: najpierw go usuń albo wgraj ten pod inną nazwą',
  );
  assert.equal(
    pl.translate('This test file is uploaded by steps of scenarios (2): take it out of each of them before deleting it'),
    'Ten plik testowy wczytują kroki scenariuszy (2): usuń go z każdego z nich, zanim go skasujesz',
  );
  assert.equal(pl.translate('Step 3 uploads a file: pick the test file it uploads'), 'Krok 3 wczytuje plik: wybierz plik testowy, który wczytuje');
  assert.equal(pl.translate('The test file faktura.pdf could not be downloaded: Test file not found'), 'Plik testowy faktura.pdf nie został pobrany: Nie znaleziono: plik testowy');
  assert.match(pl.translate("The test file faktura.pdf that came is not the one team-hub keeps: its size or its SHA-256 differs."), /^Plik testowy faktura\.pdf, który przyszedł/);
});
