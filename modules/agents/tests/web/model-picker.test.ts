// The one model picker of every provider (TEAM-11): how it finds, filters, groups and orders
// models, how its keyboard moves, what its closed control shows, its Polish, and that the AI
// settings, the run dialog and the intake form all use it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';
import type { AgentModel } from '../../../../web/src/bindings/AgentModel.ts';
import { pl } from '../../../../web/src/i18n/pl.ts';
import { formatDate, formatDateTime } from '../../../../web/src/i18n/index.ts';
import { blendedPrice, catalogError, movedCursor, optionId, perMillion, pickerView, pricesAsOf, rowValues, shownModels, sortsFor, vendorLabel, vendorOf, vendorsOf, type ModelSort } from '../../web/models.ts';
import { polish } from '../../web/pl.ts';

// The shared controls listen to the browser when they load: give the bare window of `render.ts`
// what they reach for. React is imported only now, once `render.ts` takes `web/`'s packages.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { ModelPicker, ModelPickerPanel } = await import('../../web/model-picker.tsx');

const FETCHED = '2026-12-10T08:00:00Z';

function model(id: string, name: string, inputPrice: number | null, outputPrice: number | null, contextLength: number | null, created: number | null): AgentModel {
  return { id, name, inputPrice, outputPrice, contextLength, supportsTools: true, created, pricesAsOf: FETCHED };
}

// OpenRouter's catalog: vendors in the ids, dates, contexts, and a model of unknown price.
const catalog = [
  model('anthropic/claude-sonnet-5.5', 'Anthropic: Claude Sonnet 5.5', 2, 10, 1_000_000, 1_765_000_000),
  model('openai/gpt-6-luna', 'OpenAI: GPT-6 Luna', 0.05, 0.25, 1_050_000, 1_766_000_000),
  model('z-ai/glm-6', 'Z.AI: GLM 6', 0.6, 2.2, 202_752, 1_764_000_000),
  model('anthropic/claude-haiku-5.5', 'Anthropic: Claude Haiku 5.5', 0.1, 0.5, 200_000, null),
  model('arcee-ai/trinity', 'Arcee: Trinity Żółw', 0, 0, null, 1_767_000_000),
  model('anthropic/claude-fable-5.2', 'Anthropic: Claude Fable 5.2', null, null, null, null),
];

// Anthropic's own list: ids without a vendor, contexts from its docs, no dates, prices as of a day.
const anthropic = [
  { ...model('claude-sonnet-5-5', 'Claude Sonnet 5.5', 2, 10, 1_000_000, null), pricesAsOf: '2026-12-08' },
  { ...model('claude-haiku-5-5', 'Claude Haiku 5.5', 0.1, 0.5, 1_000_000, null), pricesAsOf: '2026-12-08' },
];

const ids = (models: AgentModel[]) => models.map((each) => each.id);

test('a model’s vendor is the prefix of its OpenRouter id, else its provider, and the vendors are counted', () => {
  assert.deepEqual(
    catalog.map((each) => vendorOf(each, 'openrouter')),
    ['anthropic', 'openai', 'z-ai', 'anthropic', 'arcee-ai', 'anthropic'],
  );
  assert.deepEqual([vendorOf(anthropic[0], 'anthropic'), vendorOf(anthropic[0], 'zai'), vendorOf(anthropic[0], 'openai')], ['anthropic', 'z-ai', 'openai']);
  assert.deepEqual([vendorLabel('openai'), vendorLabel('z-ai'), vendorLabel('meta-llama'), vendorLabel('arcee-ai')], ['OpenAI', 'Z.AI', 'Meta', 'Arcee Ai']);

  assert.deepEqual(vendorsOf(catalog, 'openrouter'), [
    { vendor: 'anthropic', label: 'Anthropic', count: 3 },
    { vendor: 'arcee-ai', label: 'Arcee Ai', count: 1 },
    { vendor: 'openai', label: 'OpenAI', count: 1 },
    { vendor: 'z-ai', label: 'Z.AI', count: 1 },
  ]);
  // A provider's own list has one vendor: the picker then shows no vendor filter.
  assert.deepEqual(vendorsOf(anthropic, 'anthropic'), [{ vendor: 'anthropic', label: 'Anthropic', count: 2 }]);
});

test('the search takes every word typed, in any order, in the id, the name or the vendor’s name, accents aside', () => {
  const found = (query: string, vendor = 'all') => ids(shownModels(catalog, 'openrouter', { query, vendor, sort: 'name' }));

  assert.deepEqual(found('haiku claude'), ['anthropic/claude-haiku-5.5'], 'words in any order');
  assert.deepEqual(found('GPT-6-LUNA'), ['openai/gpt-6-luna'], 'by the id, in any case');
  assert.deepEqual(found('zolw'), ['arcee-ai/trinity'], 'Żółw is found as zolw');
  assert.deepEqual(found('z.ai'), ['z-ai/glm-6'], 'by the vendor’s name');
  assert.deepEqual(found('  '), ids(shownModels(catalog, 'openrouter', { query: '', vendor: 'all', sort: 'name' })), 'blanks narrow nothing');
  assert.deepEqual(found('', 'anthropic'), ['anthropic/claude-fable-5.2', 'anthropic/claude-haiku-5.5', 'anthropic/claude-sonnet-5.5'], 'the vendor filter');
  assert.deepEqual(found('sonnet', 'openai'), [], 'both at once');
  assert.deepEqual(ids(shownModels(anthropic, 'anthropic', { query: 'anthropic', vendor: 'all', sort: 'name' })), ['claude-haiku-5-5', 'claude-sonnet-5-5'], 'the provider’s vendor counts for its own ids');
});

test('the orders: by name, cheapest at three input tokens to one output, newest, largest context; unknowns last', () => {
  const order = (sort: 'name' | 'cheapest' | 'newest' | 'context') => ids(shownModels(catalog, 'openrouter', { query: '', vendor: 'all', sort }));

  assert.deepEqual(order('name'), ['anthropic/claude-fable-5.2', 'anthropic/claude-haiku-5.5', 'anthropic/claude-sonnet-5.5', 'arcee-ai/trinity', 'openai/gpt-6-luna', 'z-ai/glm-6']);
  assert.equal(blendedPrice(catalog[0]), 2 * 0.75 + 10 * 0.25);
  assert.equal(blendedPrice(catalog[5]), null);
  // Free first; a model of unknown price is never "the cheapest".
  assert.deepEqual(order('cheapest'), ['arcee-ai/trinity', 'openai/gpt-6-luna', 'anthropic/claude-haiku-5.5', 'z-ai/glm-6', 'anthropic/claude-sonnet-5.5', 'anthropic/claude-fable-5.2']);
  assert.deepEqual(order('newest'), ['arcee-ai/trinity', 'openai/gpt-6-luna', 'anthropic/claude-sonnet-5.5', 'z-ai/glm-6', 'anthropic/claude-fable-5.2', 'anthropic/claude-haiku-5.5']);
  assert.deepEqual(order('context'), ['openai/gpt-6-luna', 'anthropic/claude-sonnet-5.5', 'z-ai/glm-6', 'anthropic/claude-haiku-5.5', 'anthropic/claude-fable-5.2', 'arcee-ai/trinity']);
  assert.equal(catalog[0].id, 'anthropic/claude-sonnet-5.5', 'the list given is not reordered');
});

test('only the orders the models can be put in are offered', () => {
  assert.deepEqual(sortsFor(catalog), ['name', 'cheapest', 'newest', 'context']);
  assert.deepEqual(sortsFor(anthropic), ['name', 'cheapest', 'context'], 'no dates in a provider’s own list');
  assert.deepEqual(sortsFor(anthropic.map((each) => ({ ...each, contextLength: null }))), ['name', 'cheapest'], 'nor a context where none is known');
  // OpenRouter's default, known by its id alone while the catalog cannot be had.
  assert.deepEqual(sortsFor([{ ...catalog[5], pricesAsOf: null }]), ['name']);
});

test('the organization’s default is the first row unless something is typed or a vendor chosen; the keyboard stays in the rows', () => {
  const shown = shownModels(anthropic, 'anthropic', { query: '', vendor: 'all', sort: 'name' });

  assert.deepEqual(rowValues(shown, true, false), [null, 'claude-haiku-5-5', 'claude-sonnet-5-5']);
  assert.deepEqual(rowValues(shown, true, true), ['claude-haiku-5-5', 'claude-sonnet-5-5'], 'Enter after typing takes the best match');
  assert.deepEqual(rowValues(shown, false, false), ['claude-haiku-5-5', 'claude-sonnet-5-5'], 'the settings offer no default of a default');

  assert.deepEqual([movedCursor(0, 3, 'ArrowDown'), movedCursor(2, 3, 'ArrowDown'), movedCursor(0, 3, 'ArrowUp')], [1, 2, 0]);
  assert.deepEqual([movedCursor(1, 40, 'PageDown'), movedCursor(35, 40, 'PageDown'), movedCursor(5, 40, 'PageUp')], [11, 39, 0]);
  assert.deepEqual([movedCursor(7, 40, 'Home', true), movedCursor(7, 40, 'End', true), movedCursor(0, 0, 'ArrowDown')], [0, 39, 0], 'Ctrl or Cmd with Home / End');
  assert.deepEqual([movedCursor(7, 40, 'Home'), movedCursor(7, 40, 'End')], [null, null], 'alone, Home and End move the caret of the search field');
  assert.equal(movedCursor(1, 3, 'a'), null, 'typing is not moving');

  // The picker passes Ctrl or Cmd on.
  const picker = readFileSync(new URL('../../web/model-picker.tsx', import.meta.url), 'utf8');
  assert.match(picker, /movedCursor\(Math\.max\(at, 0\), rows\.length, event\.key, event\.ctrlKey \|\| event\.metaKey\)/);
});

test('a screen reader hears the filter: the active row’s id follows its model, the count is live, the row under the cursor is the selected one', () => {
  // Typing "luna" makes another model the first row: the active descendant, row 0 both times, changes with it.
  const first = (query: string) => rowValues(shownModels(catalog, 'openrouter', { query, vendor: 'all', sort: 'name' }), true, query !== '')[0];
  assert.notEqual(optionId('p', first('')), optionId('p', first('luna')));
  assert.equal(optionId('p', 'openai/gpt-6-luna'), 'p-model-openai%2Fgpt-6-luna');
  assert.notEqual(optionId('p', null), optionId('p', 'default'), 'no model id makes the default’s id');

  const picker = readFileSync(new URL('../../web/model-picker.tsx', import.meta.url), 'utf8');
  assert.match(picker, /aria-activedescendant=\{at >= 0 \? optionId\(id, rows\[at\]\) : undefined\}/);
  assert.match(picker, /id=\{optionId\(id, row\)\}/);
  assert.match(picker, /aria-autocomplete="list"/);
  assert.match(picker, /<span aria-live="polite">\{t\('\{shown\} of \{total\}'/);
  assert.match(picker, /aria-selected=\{index === at\}/, 'selection follows the cursor; the chosen model keeps its check');

  // The pointer takes the cursor only when it moves, not when the list scrolls under it.
  assert.doesNotMatch(picker, /onMouseEnter/);
  assert.match(picker, /onMouseMove=\{\(event\) => hover\(index, event\)\}/);
  assert.match(picker.slice(picker.indexOf('function hover('), picker.indexOf('function onKey(')), /if \(point !== pointer\.current\) \{/);
});

test('a catalog that could not be read says so until a refresh brings it', () => {
  assert.equal(catalogError(undefined, 'OpenRouter could not be reached'), 'OpenRouter could not be reached', 'the first read failed');
  assert.equal(catalogError(catalog, 'OpenRouter could not be reached'), null, 'a refresh then brought the catalog');
  assert.equal(catalogError(catalog, null), null);

  const runs = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');
  const hook = runs.slice(runs.indexOf('export function useProviderModels'), runs.indexOf('function money('));
  assert.match(hook, /error: live \? catalogError\(catalog\.data, catalog\.error\) : null/);
});

test('prices are per million tokens as openrouter-model-picker writes them, and dated', () => {
  assert.deepEqual([perMillion(2), perMillion(0.05), perMillion(0.001), perMillion(0), perMillion(null)], ['$2.00', '$0.05', '$0.0010', '$0', '?']);
  assert.equal(pricesAsOf(catalog), FETCHED);
  assert.equal(pricesAsOf(anthropic), '2026-12-08');
  assert.equal(pricesAsOf([{ ...catalog[5], pricesAsOf: null }]), null, 'no date for a model known by its id alone');
});

test('the closed picker shows the model with its prices and context, or the organization’s default by name', () => {
  const picker = (value: string | null, extra: Record<string, unknown> = {}) =>
    render(h(ModelPicker, { provider: 'openrouter', models: catalog, value, onChange: () => undefined, label: 'Model', ...extra }));

  const chosen = picker('anthropic/claude-sonnet-5.5');
  assert.match(chosen, /aria-label="Model: Anthropic: Claude Sonnet 5\.5"/, 'its name says what is chosen');
  assert.match(chosen, /aria-haspopup="listbox"/);
  assert.match(chosen, /aria-expanded="false"/);
  assert.match(chosen, />Anthropic: Claude Sonnet 5\.5</);
  assert.match(chosen, />\$2\.00 \/ \$10\.00</);
  assert.match(chosen, />1M</);
  // What the figures mean, for a screen reader too, which reads no tooltip.
  assert.match(chosen, /<span class="visually-hidden"> \(USD per 1M tokens: input \/ output\)<\/span>/);
  assert.match(chosen, /<span class="visually-hidden"> \(How many tokens the model reads at once\)<\/span>/);

  const fallback = picker(null, { orgDefault: 'openai/gpt-6-luna' });
  assert.match(fallback, />Organization default</);
  assert.match(fallback, />OpenAI: GPT-6 Luna</, 'the default by its name');
  assert.match(fallback, /aria-label="Model: Organization default \(OpenAI: GPT-6 Luna\)"/);

  // Where the default is not the organization's (an activity with a provider of its own, TEAM-12),
  // the entry says whose it is: on the control, to a screen reader and in the list.
  const own = picker(null, { orgDefault: 'openai/gpt-6-luna', defaultLabel: 'OpenAI’s default' });
  assert.match(own, /aria-label="Model: OpenAI’s default \(OpenAI: GPT-6 Luna\)"/);
  assert.match(own, /<span>OpenAI’s default<\/span>/);
  assert.doesNotMatch(own, /Organization default/);
  assert.match(panel(catalog, 'openrouter', { orgDefault: 'openai/gpt-6-luna', defaultName: 'OpenAI: GPT-6 Luna', defaultLabel: 'OpenAI’s default' }), /<span class="model-picker-name-text">OpenAI’s default<\/span>/);

  // A model the list does not hold (the catalog not read yet) is shown by its id.
  assert.match(picker('mistral/devstral-3'), />mistral\/devstral-3</);
  assert.doesNotMatch(picker('mistral/devstral-3'), /\$/);
});

test('the picker the AI settings disable while they save a pick stays focusable, so that the pick can hand the focus back to it', () => {
  const picker = (extra: Record<string, unknown>) => render(h(ModelPicker, { provider: 'openrouter', models: catalog, value: null, onChange: () => undefined, ...extra }));

  // A disabled button drops the focus and cannot take it again: unavailable is aria-disabled.
  const saving = picker({ disabled: true });
  assert.match(saving, /aria-disabled="true"/);
  assert.doesNotMatch(saving, /\sdisabled=""/);
  assert.doesNotMatch(picker({}), /aria-disabled/);

  // Still, a click does not open it while it is unavailable.
  const source = readFileSync(new URL('../../web/model-picker.tsx', import.meta.url), 'utf8');
  assert.match(source, /onClick=\{\(event\) => disabled \|\| \(anchor \? close\(\) : open\(event\.currentTarget\)\)\}/);
});

// The open picker with nothing typed, as `ModelPicker` gives it to its panel.
function panel(
  models: AgentModel[],
  provider: 'openrouter' | 'anthropic',
  extra: { sort?: ModelSort; onRefresh?: () => void; refreshing?: boolean; refreshNote?: string; orgDefault?: string; defaultName?: string; defaultLabel?: string } = {},
): string {
  const none = () => undefined;
  const view = pickerView(models, provider, extra.orgDefault !== undefined, { query: '', vendor: 'all', sort: extra.sort ?? 'name', cursor: 0 });

  return render(
    h(ModelPickerPanel, {
      id: 'p',
      provider,
      models,
      value: null,
      orgDefault: extra.orgDefault,
      defaultName: extra.defaultName ?? '',
      defaultLabel: extra.defaultLabel ?? 'Organization default',
      query: '',
      view,
      onRefresh: extra.onRefresh,
      refreshing: extra.refreshing ?? false,
      refreshNote: extra.refreshNote,
      search: { current: null },
      list: { current: null },
      onQuery: none,
      onVendor: none,
      onSort: none,
      onKey: none,
      hover: none,
      choose: none,
    }),
  );
}

test('the open picker of a catalog: a vendor filter with counts, every order with the one in use pressed, prices as of a moment, a refresh', () => {
  const open = panel(catalog, 'openrouter', { onRefresh: () => undefined });

  assert.match(open, /<select class="input model-picker-vendor" aria-label="Vendor">/);
  assert.match(open, />All vendors \(6\)<\/option><option value="anthropic">Anthropic \(3\)<\/option><option value="arcee-ai">Arcee Ai \(1\)<\/option>/);
  assert.match(open, /<option value="z-ai">Z\.AI \(1\)<\/option>/);

  const sorts = [...open.matchAll(/class="model-picker-sort[^"]*" aria-pressed="(true|false)">([^<]+)</g)].map((match) => `${match[2]}:${match[1]}`);
  assert.deepEqual(sorts, ['Name:true', 'Cheapest:false', 'Newest:false', 'Context size:false']);
  assert.match(panel(catalog, 'openrouter', { sort: 'cheapest' }), /class="model-picker-sort model-picker-sort-on" aria-pressed="true">Cheapest</);

  // The catalog was fetched at a moment: its date says when, to the minute.
  assert.notEqual(formatDateTime(FETCHED), formatDate(FETCHED));
  assert.ok(open.includes(`<span>prices as of ${formatDateTime(FETCHED)}</span>`), open);
  assert.match(open, /<button type="button" class="model-picker-refresh">.*Refresh prices<\/button>/);

  const refreshing = panel(catalog, 'openrouter', { onRefresh: () => undefined, refreshing: true });
  assert.match(refreshing, /<button type="button" class="model-picker-refresh" disabled="">.*Refreshing…<\/button>/);
  assert.match(open, /<span aria-live="polite">6 of 6<\/span>/);

  // What the last refresh found is said beside the button (TEAM-12), not while another runs. The
  // status is there before it has anything to say, so that a screen reader reads out what comes.
  const throttled = 'Prices were refreshed less than a minute ago; try again in a minute';
  assert.match(panel(catalog, 'openrouter', { onRefresh: () => undefined, refreshNote: throttled }), /<span class="model-picker-note" role="status">Prices were refreshed less than a minute ago; try again in a minute<\/span>/);
  assert.match(panel(catalog, 'openrouter', { onRefresh: () => undefined, refreshing: true, refreshNote: throttled }), /<span class="model-picker-note" role="status"><\/span>/);
  assert.match(open, /<span class="model-picker-note" role="status"><\/span>/);
});

test('the open picker of a provider’s own list: no vendor filter, no newest, prices as of a day, no refresh', () => {
  const open = panel(anthropic, 'anthropic');

  assert.doesNotMatch(open, /model-picker-vendor/);
  const sorts = [...open.matchAll(/class="model-picker-sort[^"]*" aria-pressed="(?:true|false)">([^<]+)</g)].map((match) => match[1]);
  assert.deepEqual(sorts, ['Name', 'Cheapest', 'Context size']);
  assert.ok(open.includes(`<span>prices as of ${formatDate('2026-12-08')}</span>`), open);
  assert.doesNotMatch(open, /model-picker-refresh/);

  // A model known by its id alone: one order, so no order to choose, and no date.
  const bare = panel([{ ...catalog[5], pricesAsOf: null }], 'openrouter');
  assert.doesNotMatch(bare, /model-picker-sorts/);
  assert.doesNotMatch(bare, /prices as of/);
});

test('every phrase of the picker has its Polish, after openrouter-model-picker’s own', () => {
  const source = readFileSync(new URL('../../web/model-picker.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\('((?:[^'\\]|\\.)+)'/g)].map((match) => match[1].replace(/\\'/g, "'"));

  assert.ok(phrases.length >= 15, `${phrases.length} phrases`);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in polish) && !(phrase in pl)), []);
  assert.deepEqual(
    [polish.Cheapest, polish.Newest, polish['Refresh prices'], polish['prices as of {date}'], polish['{shown} of {total}']],
    ['Najtańsze', 'Najnowsze', 'Odśwież ceny', 'ceny z {date}', '{shown} z {total}'],
  );
});

test('the AI settings, the run dialog and the intake form all pick the model with it, the latter two with the activity’s model as the default', () => {
  const read = (file: string) => readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8');
  const settings = read('settings.tsx');
  const runs = read('runs.tsx');
  const intake = read('intake.tsx');

  for (const source of [settings, runs, intake]) {
    assert.doesNotMatch(source, /modelOptions/, 'the old pickers are gone');
    // The settings offer only what the instance's administrator allows of them.
    assert.match(source, /<ModelPicker\n\s+provider=\{[^}]+\}\n\s+models=\{(offered\.models|onlyAllowed\(offered\.models, allowedModels\([^)]+\)\))\}/);
    assert.match(source, /onRefresh=\{offered\.refresh\}\n\s+refreshing=\{offered\.refreshing\}/);
  }

  // Settings: the default model of the provider shown, saved as it is picked; no default of a default.
  const card = settings.slice(settings.indexOf('<ModelPicker'), settings.indexOf('/>', settings.indexOf('<ModelPicker')));
  assert.match(card, /provider=\{active\.id\}/);
  assert.match(card, /value=\{active\.defaultModel\}/);
  assert.match(card, /saveProvider\(\{ defaultModel \}, t\('Saved'\)\)/);
  assert.doesNotMatch(card, /orgDefault/);

  // The run dialog and the intake form: null is the activity's model (TEAM-12: its own, else the
  // organization's default), sent as no model.
  const dialog = runs.slice(runs.indexOf('export function StartDialog'), runs.indexOf('export function RunnerLine'));
  assert.match(dialog, /const \[model, setModel\] = useState<string \| null>\(null\);/);
  // An activity with a provider of its own calls the default entry its own, not the organization's.
  assert.match(dialog, /value=\{model\}\n\s+orgDefault=\{asks\.model\}\n\s+defaultLabel=\{asks\.own \? t\('This activity’s default'\) : undefined\}\n\s+onChange=\{setModel\}/);
  assert.match(dialog, /model: inCode \? null : model,/);
  assert.match(intake, /value=\{model\}\n\s+orgDefault=\{asks\?\.model \?\? server\.defaultModel\}\n\s+defaultLabel=\{asks\?\.own \? t\('This activity’s default'\) : undefined\}\n\s+onChange=\{setModel\}/);

  // Closing hands the focus back to the control, unless a click gave it to something else.
  const picker = readFileSync(new URL('../../web/model-picker.tsx', import.meta.url), 'utf8');
  const close = picker.slice(picker.indexOf('function close()'), picker.indexOf('function choose('));
  assert.match(close, /document\.activeElement === document\.body\) \{\n\s+control\?\.focus\(\);/);

  // The refresh asks the server to fetch the catalog again, and only a catalog has one; what it
  // found is said beside the button (TEAM-12).
  const hook = runs.slice(runs.indexOf('export function useProviderModels'), runs.indexOf('function money('));
  assert.match(hook, /api\.post<AgentModelsRefresh>\(`\$\{BASE\}\/providers\/\$\{provider\}\/models\/refresh`\)/);
  assert.match(hook, /setNote\(\{ source: asked, phrase: refreshPhrase\(refreshed\.outcome\) \}\)/);
  assert.match(hook, /refresh: live \? refresh : undefined/);
});
