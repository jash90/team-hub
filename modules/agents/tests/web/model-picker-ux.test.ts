// TEAM-95: what the check of the model picker on OpenRouter's 386 models found: the controls went
// out of view when the list scrolled to the model chosen, inside a second scrollbar; the row under
// the keyboard's cursor was hard to see; Meta was listed twice; and Enter with a vendor chosen.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';
import type { AgentModel } from '../../../../web/src/bindings/AgentModel.ts';
import { enterRow, listScroll, pickerView, shownModels, VENDOR_ALIASES, VENDOR_LABELS, vendorLabel, vendorOf, vendorsOf } from '../../web/models.ts';

// As in model-picker.test.ts: the shared controls reach for the window when they load.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { ModelPickerPanel } = await import('../../web/model-picker.tsx');

function model(id: string, name: string, inputPrice: number | null, outputPrice: number | null, contextLength: number | null, created: number | null): AgentModel {
  return { id, name, inputPrice, outputPrice, contextLength, supportsTools: true, created, pricesAsOf: '2026-12-10T08:00:00Z' };
}

const catalog = [
  model('anthropic/claude-sonnet-5.5', 'Anthropic: Claude Sonnet 5.5', 2, 10, 1_000_000, 1_765_000_000),
  model('openai/gpt-6-luna', 'OpenAI: GPT-6 Luna', 0.05, 0.25, 1_050_000, 1_766_000_000),
  model('z-ai/glm-6', 'Z.AI: GLM 6', 0.6, 2.2, 202_752, 1_764_000_000),
  model('anthropic/claude-haiku-5.5', 'Anthropic: Claude Haiku 5.5', 0.1, 0.5, 200_000, null),
  model('arcee-ai/trinity', 'Arcee: Trinity', 0, 0, null, 1_767_000_000),
  model('anthropic/claude-fable-5.2', 'Anthropic: Claude Fable 5.2', null, null, null, null),
];

const ids = (models: AgentModel[]) => models.map((each) => each.id);

/** The props of an open panel of OpenRouter's `models`, of the vendor chosen (all by default), with a refresh. */
function panelProps(models: AgentModel[], state: { vendor?: string } = {}) {
  const none = () => undefined;

  return {
    id: 'p',
    provider: 'openrouter' as const,
    models,
    value: null,
    defaultName: '',
    defaultLabel: 'Organization default',
    query: '',
    view: pickerView(models, 'openrouter', false, { query: '', vendor: state.vendor ?? 'all', sort: 'name', cursor: 0 }),
    onRefresh: () => undefined,
    refreshing: false,
    search: { current: null },
    list: { current: null },
    onQuery: none,
    onVendor: none,
    onSort: none,
    onKey: none,
    hover: none,
    choose: none,
  };
}

/** The declarations of the first rule of `css` whose selector is exactly `selector`. */
function rule(css: string, selector: string): string {
  const text = `\n${css}`;
  const at = text.indexOf(`\n${selector} {`);
  assert.ok(at >= 0, `no rule ${selector}`);

  return text.slice(text.indexOf('{', at) + 1, text.indexOf('}', at));
}

const styles = readFileSync(new URL('../../web/styles.css', import.meta.url), 'utf8');

test('the search field, the filter, the orders and the refresh stay above the list, the one box that scrolls, and only it scrolls to a row', () => {
  // In the panel the controls come first, and none of them is in the list.
  const open = render(h(ModelPickerPanel, panelProps(catalog)));
  const list = open.slice(open.indexOf('<div id="p-list"'));
  assert.match(open, /^<div class="model-picker"><div class="model-picker-toolbar"><input /);
  assert.match(open, /<\/div><\/div><div id="p-list" class="model-picker-list" role="listbox" aria-label="Models">/);
  for (const control of ['<input', '<select', 'model-picker-sort', 'model-picker-refresh', 'model-picker-meta']) {
    assert.ok(!list.includes(control), `${control} is not in the list`);
  }

  // The popover around them does not scroll (a popover scrolls of its own): the list alone does,
  // and the toolbar keeps its height.
  const popover = rule(styles, '.popover.model-picker-popover');
  assert.match(popover, /overflow: hidden;/);
  assert.doesNotMatch(popover, /max-height/, 'the popover’s own height, which its placement on screen counts on');
  assert.match(rule(styles, '.model-picker-list'), /min-height: 0;\n\s+overflow-y: auto;/);
  assert.match(rule(styles, '.model-picker-toolbar'), /flex: none;/);
  for (const box of ['.model-picker', '.model-picker-toolbar']) {
    assert.doesNotMatch(rule(styles, box), /overflow|max-height/, `${box} does not scroll`);
  }
  const picker = readFileSync(new URL('../../web/model-picker.tsx', import.meta.url), 'utf8');
  assert.match(picker, /<Popover anchor=\{anchor\} onClose=\{close\} className="model-picker-popover"/);
  const popoverSource = readFileSync(new URL('../../../../web/src/components/ui/popover.tsx', import.meta.url), 'utf8');
  assert.match(popoverSource, /className=\{className \? `popover \$\{className\}` : 'popover'\}/);

  // `scrollIntoView` scrolls every box around the row, the panel too: the picker sets the list's own scroll.
  assert.doesNotMatch(picker, /scrollIntoView/);
  assert.match(picker, /box\.scrollTop = top;/);

  // A list 300 px high, scrolled 100 px down; rows 30 px high.
  const view = { scrollTop: 100, height: 300 };
  assert.equal(listScroll(view, { top: 150, height: 30 }), null, 'a row in view stays');
  assert.equal(listScroll(view, { top: 390, height: 30 }), 120, 'a row below comes up to the bottom edge');
  assert.equal(listScroll(view, { top: 40, height: 30 }), 40, 'a row above comes down to the top edge');
  assert.equal(listScroll(view, { top: 3000, height: 30 }, true), 2865, 'on opening, the model chosen is in the middle');
  assert.equal(listScroll(view, { top: 60, height: 30 }, true), 0, 'never above the top');
  assert.equal(listScroll({ scrollTop: 0, height: 300 }, { top: 60, height: 30 }, true), null, 'nor moved when it is there');
});

/** A colour's relative luminance and the contrast of two, as WCAG 2 defines them. */
function contrast(first: string, second: string): number {
  const luminance = (hex: string) => {
    const [r, g, b] = [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16) / 255).map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));

    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const [light, dark] = [luminance(first), luminance(second)].sort((a, b) => b - a);

  return (light + 0.05) / (dark + 0.05);
}

test('the row under the keyboard’s cursor has a ring in the accent that stands out in both themes, and its texts read on its tint', () => {
  const cursor = rule(styles, '.model-picker-row.picker-cursor');
  assert.match(cursor, /background: var\(--accent-soft\);/);
  assert.match(cursor, /box-shadow: inset 0 0 0 2px var\(--accent\);/);
  assert.match(rule(styles, '.model-picker-row.picker-cursor :is(.model-picker-id, .model-picker-price, .model-picker-context)'), /color: var\(--ink\);/);

  const app = readFileSync(new URL('../../../../web/src/styles.css', import.meta.url), 'utf8');
  const themes = { light: rule(app, ':root'), dark: rule(app, ":root[data-theme='dark']") };

  for (const [theme, tokens] of Object.entries(themes)) {
    const token = (name: string) => tokens.match(new RegExp(`--${name}: (#[0-9a-f]{6});`))?.[1] ?? assert.fail(`${theme} has no --${name}`);
    // A background alone is not seen: the shared pickers' grey is barely darker than the panel.
    assert.ok(contrast(token('sunk'), token('surface')) < 1.5, theme);
    // The ring against the panel and against the tint: 3:1 for a mark (WCAG 1.4.11); the texts on the tint 4.5:1.
    assert.ok(contrast(token('accent'), token('surface')) >= 3, `${theme}: the ring on the panel`);
    assert.ok(contrast(token('accent'), token('accent-soft')) >= 3, `${theme}: the ring on the tint`);
    assert.ok(contrast(token('ink'), token('accent-soft')) >= 4.5, `${theme}: the texts on the tint`);
    assert.ok(contrast(token('accent'), token('accent-soft')) >= 4.5, `${theme}: the model chosen, in the accent, on the tint`);
  }
});

// The vendors of OpenRouter's catalog of models that call tools, as it was on 2026-12-10 (386 models).
const LIVE_VENDORS = 'aion-labs amazon anthropic baidu bytedance-seed cohere deepseek elorian fireworks google ibm-granite inclusionai kt liquid meta meta-llama minimax mistralai moonshotai motif-technologies nvidia openai particle-ai perceptron prism-ml qwen radixark recursive reflection rekaai relace sakana scaledown stepfun tencent thinkingmachines upstage x-ai xiaomi z-ai'.split(' ');

test('a vendor with two prefixes is listed once: Meta’s meta/ and meta-llama/ models are one vendor', () => {
  const meta = [
    model('meta/muse-spark-1.3', 'Meta: Muse Spark 1.3', 1, 4, 1_000_000, 1_768_000_000),
    model('meta-llama/llama-4-maverick', 'Meta: Llama 4 Maverick', 0.15, 0.6, 1_048_576, 1_743_000_000),
    model('meta-llama/llama-3.3-70b-instruct', 'Meta: Llama 3.3 70B Instruct', 0.1, 0.3, 131_072, 1_733_000_000),
  ];
  const models = [...catalog, ...meta];

  assert.deepEqual(vendorsOf(models, 'openrouter')[0], { vendor: 'anthropic', label: 'Anthropic', count: 3 });
  assert.deepEqual(vendorsOf(models, 'openrouter').filter((entry) => entry.label === 'Meta'), [{ vendor: 'meta', label: 'Meta', count: 3 }]);
  assert.deepEqual(ids(shownModels(models, 'openrouter', { query: '', vendor: 'meta', sort: 'name' })), ['meta-llama/llama-3.3-70b-instruct', 'meta-llama/llama-4-maverick', 'meta/muse-spark-1.3']);
  assert.deepEqual(ids(shownModels(models, 'openrouter', { query: 'llama', vendor: 'all', sort: 'name' })), ['meta-llama/llama-3.3-70b-instruct', 'meta-llama/llama-4-maverick'], 'the id is still searched as it is');

  const open = render(h(ModelPickerPanel, panelProps(models, { vendor: 'meta' })));
  assert.equal([...open.matchAll(/<option value="[^"]*"(?: selected="")?>Meta \(/g)].length, 1, open);
  assert.match(open, /<option value="meta" selected="">Meta \(3\)<\/option>/);
  assert.match(open, /<span class="model-picker-id">Meta · meta-llama\/llama-4-maverick<\/span>/);

  // The map stays whole: every prefix it folds goes to one listed under a name, never to another alias.
  for (const [alias, vendor] of Object.entries(VENDOR_ALIASES)) {
    assert.ok(!(vendor in VENDOR_ALIASES), `${alias} goes to ${vendor}, itself an alias`);
    assert.equal(vendorLabel(alias), vendorLabel(vendor), alias);
  }

  // No two vendors are listed under one name: neither the names the picker knows, nor OpenRouter's vendors.
  const named = (prefixes: string[]) => {
    const byLabel = new Map<string, Set<string>>();
    for (const prefix of prefixes) {
      const vendor = vendorOf(model(`${prefix}/x`, 'x', 0, 0, null, null), 'openrouter');
      byLabel.set(vendorLabel(vendor), (byLabel.get(vendorLabel(vendor)) ?? new Set()).add(vendor));
    }

    return [...byLabel].filter(([, vendors]) => vendors.size > 1).map(([label]) => label);
  };
  assert.deepEqual(named(Object.keys(VENDOR_LABELS)), []);
  assert.deepEqual(named(LIVE_VENDORS), []);
  assert.equal(new Set(LIVE_VENDORS.map((prefix) => vendorOf(model(`${prefix}/x`, 'x', 0, 0, null, null), 'openrouter'))).size, LIVE_VENDORS.length - 1, 'meta and meta-llama are one');
});

test('Enter takes the row under the cursor, and with no row does nothing', () => {
  assert.deepEqual(enterRow(['a', 'b', 'c'], 1), { row: 'b' });
  assert.deepEqual(enterRow([null, 'a'], 0), { row: null }, 'the default’s row is a row');
  assert.equal(enterRow([], -1), undefined, 'no row: nothing');
  // No row under the cursor takes no row, not the first (TEAM-104): the picker never gets there, see below.
  assert.equal(enterRow(['a', 'b'], -1), undefined);
  assert.equal(enterRow(['a', 'b'], 2), undefined);

  // The cursor the picker keeps (0 or more: opening, a search, a vendor, the pointer, a key) is on
  // a row whenever a row is shown, however far past the rows it went; -1 is only for no row.
  for (const state of [
    { query: '', vendor: 'all' },
    { query: '', vendor: 'openai' },
    { query: 'gpt', vendor: 'all' },
    { query: 'gemini', vendor: 'openai' },
  ]) {
    for (const offersDefault of [true, false]) {
      for (const cursor of [0, 1, 6, 50]) {
        const view = pickerView(catalog, 'openrouter', offersDefault, { ...state, sort: 'name', cursor });
        const where = `${JSON.stringify(state)} default ${offersDefault} cursor ${cursor}`;

        assert.equal(view.at, view.rows.length === 0 ? -1 : Math.min(cursor, view.rows.length - 1), where);
        assert.equal(enterRow(view.rows, view.at) === undefined, view.rows.length === 0, where);
      }
    }
  }

  // With a vendor chosen after the cursor went far down the whole list, the cursor is on a row of that vendor.
  const narrowed = pickerView(catalog, 'openrouter', true, { query: '', vendor: 'openai', sort: 'name', cursor: 6 });
  assert.deepEqual(narrowed.rows, ['openai/gpt-6-luna']);
  assert.deepEqual(enterRow(narrowed.rows, narrowed.at), { row: 'openai/gpt-6-luna' });
  const nothing = pickerView(catalog, 'openrouter', true, { query: 'gemini', vendor: 'openai', sort: 'name', cursor: 0 });
  assert.equal(enterRow(nothing.rows, nothing.at), undefined);

  // The picker keeps Enter to itself, row or none, and leaves an Enter that ends an IME composition to it.
  const picker = readFileSync(new URL('../../web/model-picker.tsx', import.meta.url), 'utf8');
  const onKey = picker.slice(picker.indexOf('function onKey('), picker.indexOf('return (', picker.indexOf('function onKey(')));
  assert.match(onKey, /else if \(event\.key === 'Enter' && !event\.nativeEvent\.isComposing\) \{[^}]*event\.preventDefault\(\);\n\s+const taken = enterRow\(rows, at\);\n\n\s+if \(taken\) \{\n\s+choose\(taken\.row\);/);
});

// Source-level: the test harness renders to markup and runs no effect or handler.
test('a search, a vendor or an order brings the list back to its top, where the cursor goes, even when the cursor was already on the first row', () => {
  const picker = readFileSync(new URL('../../web/model-picker.tsx', import.meta.url), 'utf8');
  const start = picker.indexOf('function narrow(');
  const narrow = picker.slice(start, picker.indexOf('\n  }\n', start));
  assert.match(narrow, /setCursor\(0\);/);
  assert.match(narrow, /list\.current\.scrollTop = 0;/, 'the list scrolled by its scrollbar would keep the first row out of view');
});
