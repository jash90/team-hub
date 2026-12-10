// The Polish of the model providers (TEAM-9, OpenRouter TEAM-8, Z.AI TEAM-10): what the server says when a
// provider refuses a run, and the words of the settings card where an owner chooses the provider;
// and how OpenRouter's catalog is offered and searched in the pickers.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { pl } from '../../../../web/src/i18n/pl.ts';
import { CATALOG_RETRY_MS, catalogSource, contextText, hasCatalog, perMillion, readCatalog, shownModels } from '../../web/models.ts';
import { polish } from '../../web/pl.ts';
import { serverSave } from '../../web/server-save.ts';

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

test('Save names the provider only when one is picked, and never one left without a key', () => {
  const form = { picked: null, active: 'anthropic' as const, keyConfigured: true, apiKey: '', apiUrl: null, cap: null };

  assert.equal(serverSave(form), null, 'nothing to save');
  // Only the cap changed: a page loaded before another owner switched provider does not switch back.
  assert.deepEqual(serverSave({ ...form, cap: '20' }), { providers: [{ id: 'anthropic', apiKey: '', apiUrl: undefined }], monthlyCapUsd: 20 });
  assert.deepEqual(serverSave({ ...form, cap: '' })?.monthlyCapUsd, null, 'a blank cap is no cap');

  const openai = { ...form, picked: 'openai' as const, active: 'openai' as const, keyConfigured: false };
  assert.equal(serverSave(openai), null, 'OpenAI has no key yet and none is typed');
  assert.equal(serverSave({ ...openai, apiKey: '   ', cap: '20' }), null);
  assert.deepEqual(serverSave({ ...openai, apiKey: 'sk-new' }), {
    provider: 'openai',
    providers: [{ id: 'openai', apiKey: 'sk-new', apiUrl: undefined }],
    monthlyCapUsd: undefined,
  });
  assert.equal(serverSave({ ...openai, keyConfigured: true })?.provider, 'openai', 'its stored key is enough');
});

test('what goes wrong with OpenRouter comes out in Polish', () => {
  assert.equal(server.translate('The model vendor/missing is not available on OpenRouter'), 'Model vendor/missing nie jest dostępny w OpenRouter');
  assert.equal(
    server.translate('OpenRouter could not be reached, so its models cannot be listed; try again later'),
    'Nie udało się połączyć z OpenRouter, więc nie można pokazać jego modeli; spróbuj ponownie później',
  );
  assert.equal(
    server.translate('OpenRouter could not be reached, so the model cannot be checked; try again later'),
    'Nie udało się połączyć z OpenRouter, więc nie można sprawdzić modelu; spróbuj ponownie później',
  );
  assert.equal(server.translate("OpenRouter's models are being fetched; try again shortly"), 'Trwa pobieranie modeli OpenRouter; spróbuj ponownie za chwilę');
  assert.equal(server.translate('Provider not found'), 'Nie znaleziono: dostawca modelu');
  assert.equal(polish['No key is stored. Create one in the OpenRouter settings.'], 'Nie zapisano klucza. Utwórz go w ustawieniach OpenRouter.');
});

const priced = { supportsTools: true, created: null, pricesAsOf: '2026-12-10T08:00:00Z' };
const catalog = [
  { ...priced, id: 'anthropic/claude-sonnet-5.5', name: 'Anthropic: Claude Sonnet 5.5', inputPrice: 2, outputPrice: 10, contextLength: 1_000_000 },
  { ...priced, id: 'openai/gpt-6-luna', name: 'OpenAI: GPT-6 Luna', inputPrice: 0.05, outputPrice: 0.25, contextLength: 1_050_000 },
  { ...priced, id: 'z-ai/glm-6', name: 'Z.AI: GLM 6', inputPrice: 0, outputPrice: 0, contextLength: 202_752 },
  { ...priced, id: 'anthropic/claude-fable-5.2', name: 'Anthropic: Claude Fable 5.2', inputPrice: null, outputPrice: null, contextLength: null },
];

test('OpenRouter models are offered with their prices and context, and found by name or id', () => {
  // The picker's rows show these prices per million tokens and this context (TEAM-11).
  assert.deepEqual(
    catalog.map((model) => `${perMillion(model.inputPrice)} / ${perMillion(model.outputPrice)}`),
    ['$2.00 / $10.00', '$0.05 / $0.25', '$0 / $0', '? / ?'],
  );

  const found = (query: string) => shownModels(catalog, 'openrouter', { query, vendor: 'all', sort: 'name' }).map((model) => model.id);
  assert.deepEqual(found('sonnet'), ['anthropic/claude-sonnet-5.5']);
  assert.deepEqual(found('GPT-6-LUNA'), ['openai/gpt-6-luna'], 'by the id, which the name does not show');
  assert.deepEqual(found('anthropic/'), ['anthropic/claude-fable-5.2', 'anthropic/claude-sonnet-5.5']);
  assert.deepEqual(found('mistral'), []);
  assert.equal(found('').length, 4, 'nothing typed keeps every model');

  assert.deepEqual([contextText(8192), contextText(200_000), contextText(1_000_000)], ['8192', '200K', '1M']);
  assert.deepEqual([hasCatalog('openrouter'), hasCatalog('openai'), hasCatalog('anthropic')], [true, false, false]);
});

test('the pickers read OpenRouter\'s catalog again when its address changes', () => {
  const before = catalogSource('openrouter', 'https://openrouter.ai/api/v1');

  assert.notEqual(catalogSource('openrouter', 'https://proxy.example.com/api/v1'), before, 'another address is another catalog');
  assert.equal(catalogSource('openrouter', 'https://openrouter.ai/api/v1'), before, 'the same address is read once');
  assert.deepEqual([catalogSource('openai', 'https://api.openai.com/v1'), catalogSource(undefined, undefined)], [null, null], 'no catalog to read');

  // The hook reads the catalog again exactly when that source changes.
  const source = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');
  const hook = source.slice(source.indexOf('export function useProviderModels'), source.indexOf('function money('));
  assert.match(hook, /const source = catalogSource\(provider, apiUrl\);/);
  assert.match(hook, /useRemote\([^\n]*, \[source\]\);/);
});

test('the pickers ask for OpenRouter\'s catalog again while the server fetches it for the first time', async () => {
  const fetching = Object.assign(new Error('try again shortly'), { status: 503, code: 'fetching' });
  const waits: number[] = [];
  const wait = async (ms: number) => {
    waits.push(ms);
  };
  let answers = 0;

  // TEAM-63: the fetch is done after two "fetching" answers, and the catalog comes in.
  const catalog = await readCatalog(async () => {
    answers += 1;
    if (answers <= 2) {
      throw fetching;
    }

    return ['openai/gpt-5'];
  }, wait);
  assert.deepEqual(catalog, ['openai/gpt-5']);
  assert.deepEqual(waits, [CATALOG_RETRY_MS, CATALOG_RETRY_MS]);

  // Another failure (OpenRouter cannot be reached) is shown at once.
  const unreachable = Object.assign(new Error('unreachable'), { status: 502, code: 'upstream' });
  waits.length = 0;
  await assert.rejects(readCatalog(async () => Promise.reject(unreachable), wait), unreachable);
  assert.deepEqual(waits, []);

  // A fetch that never ends is given up on, and its "try again shortly" shown.
  let asked = 0;
  await assert.rejects(
    readCatalog(async () => {
      asked += 1;
      throw fetching;
    }, wait),
    fetching,
  );
  assert.ok(asked > 1 && waits.length === asked - 1 && waits.length * CATALOG_RETRY_MS >= 20_000, `asked ${asked} times`);
});

test('Z.AI has a card of its own: where its key is made, its Coding Plan address, and its GLM models without a catalog', () => {
  const source = readFileSync(new URL('../../web/settings.tsx', import.meta.url), 'utf8');
  const places = source.slice(source.indexOf('const KEY_PLACES'), source.indexOf('/** The server as an agent'));
  const zai = places.slice(places.indexOf('  zai: {'));

  assert.match(zai, /where: \(\) => t\('No key is stored\. Create one among the API keys of your Z\.AI account\.'\)/);
  assert.match(zai, /address: \(\) => t\('For a GLM Coding Plan, set https:\/\/api\.z\.ai\/api\/coding\/paas\/v4;/);
  // The address field takes the provider's own hint, and the gateway hint for the others.
  assert.match(source, /hint=\{KEY_PLACES\[active\.id\]\.address\?\.\(\) \?\? t\('Only change this to go through a gateway of your own\. It must be https\.'\)\}/);
  assert.equal(
    polish['For a GLM Coding Plan, set https://api.z.ai/api/coding/paas/v4; otherwise only change this to go through a gateway of your own. It must be https.'],
    'Dla planu GLM Coding Plan ustaw https://api.z.ai/api/coding/paas/v4; poza tym zmień tylko wtedy, gdy ruch ma iść przez własną bramkę. Adres musi zaczynać się od https.',
  );
  assert.equal(polish['No key is stored. Create one among the API keys of your Z.AI account.'], 'Nie zapisano klucza. Utwórz go wśród kluczy API swojego konta Z.AI.');

  // Its models are the settings' list, with their prices, never a catalog read live.
  assert.equal(hasCatalog('zai'), false);
  assert.equal(catalogSource('zai', 'https://api.z.ai/api/paas/v4'), null);
  const glm = [
    { id: 'glm-5.4', name: 'GLM-5.4', inputPrice: 1.4, outputPrice: 4.4, contextLength: null, supportsTools: true, created: null, pricesAsOf: '2026-12-10' },
    { id: 'glm-5.3-flash', name: 'GLM-5.3-Flash', inputPrice: 0.15, outputPrice: 0.5, contextLength: null, supportsTools: true, created: null, pricesAsOf: '2026-12-10' },
  ];
  assert.deepEqual(
    shownModels(glm, 'zai', { query: '', vendor: 'all', sort: 'cheapest' }).map((model) => `${model.name} · ${perMillion(model.inputPrice)} / ${perMillion(model.outputPrice)}`),
    ['GLM-5.3-Flash · $0.15 / $0.50', 'GLM-5.4 · $1.40 / $4.40'],
  );
});

test('what goes wrong with Z.AI comes out in Polish', () => {
  assert.equal(
    server.translate('The model provider says the account has reached a limit of its plan (Weekly/Monthly Limit Exhausted.)'),
    'Dostawca modelu informuje, że konto osiągnęło limit swojego planu (Weekly/Monthly Limit Exhausted.)',
  );
  assert.equal(server.translate('Asking GLM-5.4'), 'Pytam model GLM-5.4');
});
