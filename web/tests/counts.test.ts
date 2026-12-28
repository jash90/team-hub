// Counters agree with their number (TEAM-196): "1 test", "5 tests", and the three forms of Polish.
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';

import './render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { location: { reload: () => undefined } });

const { countOf, setLanguage, t } = await import('../src/i18n/index.ts');
const { plPlurals } = await import('../src/i18n/pl.ts');

function inPolish(check: () => void): void {
  setLanguage('pl');
  try {
    check();
  } finally {
    setLanguage('en');
  }
}

test('a counter takes the singular for 1 alone in English, and one of three forms in Polish', () => {
  assert.deepEqual([0, 1, 2, 5].map((count) => countOf(count, 'test', 'tests')), ['0 tests', '1 test', '2 tests', '5 tests']);

  inPolish(() => {
    assert.deepEqual([0, 1, 2, 5, 12, 22].map((count) => countOf(count, 'test', 'tests')), ['0 testów', '1 test', '2 testy', '5 testów', '12 testów', '22 testy']);

    const forms: Record<string, [string, string, string]> = {
      finding: ['1 znalezisko', '2 znaleziska', '5 znalezisk'],
      screenshot: ['1 zrzut ekranu', '2 zrzuty ekranu', '5 zrzutów ekranu'],
      element: ['1 element', '2 elementy', '5 elementów'],
      picture: ['1 obraz', '2 obrazy', '5 obrazów'],
      recording: ['1 nagranie', '2 nagrania', '5 nagrań'],
      file: ['1 plik', '2 pliki', '5 plików'],
      proposal: ['1 propozycja', '2 propozycje', '5 propozycji'],
      row: ['1 wiersz', '2 wiersze', '5 wierszy'],
      turn: ['1 tura', '2 tury', '5 tur'],
      'working tree': ['1 drzewo robocze', '2 drzewa robocze', '5 drzew roboczych'],
      'pull request': ['1 pull request', '2 pull requesty', '5 pull requestów'],
      'open issue assigned to you': ['1 otwarte zadanie przypisane do Ciebie', '2 otwarte zadania przypisane do Ciebie', '5 otwartych zadań przypisanych do Ciebie'],
      'open pull request': ['1 otwarty pull request', '2 otwarte pull requesty', '5 otwartych pull requestów'],
      branch: ['1 gałąź', '2 gałęzie', '5 gałęzi'],
      'new commit': ['1 nowy commit', '2 nowe commity', '5 nowych commitów'],
      pt: ['1 pkt', '2 pkt', '5 pkt'],
    };

    for (const [noun, said] of Object.entries(forms)) {
      assert.deepEqual([1, 2, 5].map((count) => countOf(count, noun, '')), said);
    }

    // Inside a sentence, every form fits.
    const deleted = (count: number) => t('{issues} deleted', { issues: countOf(count, 'issue', 'issues') });
    assert.deepEqual([1, 2, 5].map(deleted), ['Usunięto 1 zadanie', 'Usunięto 2 zadania', 'Usunięto 5 zadań']);
  });
});

test('every noun counted on the web and in the desktop app has its Polish forms', () => {
  const root = new URL('../../', import.meta.url);
  // A module may have no screens.
  const screens = readdirSync(new URL('modules/', root)).map((name) => `modules/${name}/web/`).filter((folder) => existsSync(new URL(folder, root)));
  const folders = ['web/src/', 'apps/desktop/ui/src/', ...screens];
  const nouns = folders.flatMap((folder) =>
    readdirSync(new URL(folder, root), { recursive: true, encoding: 'utf8' })
      .filter((name) => /\.tsx?$/.test(name))
      // The count can hold calls of its own; the nouns are the texts after it: one, many, and the key when there is one.
      .flatMap((name) => [...readFileSync(new URL(`${folder}${name}`, root), 'utf8').matchAll(/countOf\([^']*?, '([^']+)', '[^']+'(?:, '([^']+)')?\)/g)].map((match) => match[2] ?? match[1])),
  );

  assert.ok(nouns.includes('issue (finding)') && nouns.includes('turn'), 'the counters are found');
  assert.deepEqual([...new Set(nouns)].filter((noun) => !(noun in plPlurals)), []);
});
