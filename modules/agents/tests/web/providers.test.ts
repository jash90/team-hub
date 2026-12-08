// The Polish of the model providers (TEAM-9): what the server says when OpenAI refuses a run, and
// the words of the settings card where an owner chooses the provider.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { pl } from '../../../../web/src/i18n/pl.ts';
import { polish } from '../../web/pl.ts';

const server = serverTranslator(exact, patterns);

test('what goes wrong with a provider comes out in Polish', () => {
  assert.equal(
    server.translate('The model provider says the account has no credit left (You exceeded your current quota.)'),
    'Dostawca modelu informuje, że na koncie nie ma już środków (You exceeded your current quota.)',
  );
  assert.equal(
    server.translate('A proposal was refused: The arguments of this call are not valid JSON; make the call again'),
    'Propozycja nie została przyjęta: Argumenty tego wywołania nie są poprawnym JSON-em; wywołaj narzędzie ponownie',
  );
  assert.equal(server.translate('Asking GPT-6.2 Sol'), 'Pytam model GPT-6.2 Sol');
});

test('every phrase of the server agent card has its Polish', () => {
  const source = readFileSync(new URL('../../web/settings.tsx', import.meta.url), 'utf8');
  const card = source.slice(source.indexOf('const KEY_PLACES'), source.indexOf('/** Runners: the programs'));
  const phrases = [...card.matchAll(/\bt\('((?:[^'\\]|\\.)+)'/g)].map((match) => match[1].replace(/\\'/g, "'"));

  assert.ok(phrases.includes('Model provider') && phrases.includes('{provider} API key'));
  // The module's own phrases, or the interface's common ones (Save, Saved).
  assert.deepEqual(phrases.filter((phrase) => !(phrase in polish) && !(phrase in pl)), []);
  assert.equal(polish['{provider} API key'].replace('{provider}', 'OpenAI'), 'Klucz API: OpenAI');
});
