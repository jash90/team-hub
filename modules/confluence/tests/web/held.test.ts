// What a page whose edits were not sent to Confluence says on it (`push::held_reason`, TEAM-58),
// in Polish, with the reason inside translated too.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';

const translator = serverTranslator(exact, patterns);
const held = (reason: string) =>
  `These edits were not sent to Confluence. ${reason}. Until they are, changes made in Confluence do not arrive here; detaching the page keeps the edits here as an ordinary page`;

test('a held page says in Polish that its edits were not sent, why, and that Confluence changes wait', () => {
  const cases: [string, string][] = [
    ['The page was changed in Confluence after the version these edits started from; neither side was overwritten', 'Strona została zmieniona w Confluence po wersji'],
    ["Elements kept from Confluence (such as macros) were removed from this page here; restore them from the page's history, or detach the page", 'Elementy zachowane z Confluence'],
    ['Pages with attachments can be edited only in Confluence for now', 'Strony z załącznikami'],
  ];

  for (const [reason, polish] of cases) {
    const text = translator.translate(held(reason));

    assert.ok(text.startsWith(`Tych zmian nie wysłano do Confluence. ${polish}`), text);
    assert.ok(text.endsWith('Dopóki nie zostaną wysłane, zmiany wprowadzone w Confluence tu nie docierają; odłączenie strony zachowa te zmiany tutaj jako zwykłą stronę'), text);
  }
});
