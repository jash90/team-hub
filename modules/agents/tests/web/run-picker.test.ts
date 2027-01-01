// The engine and provider picker of a run in code (TEAM-39): which pairs can be picked, from what the
// runners announce and the keys the person stored, with the reason for each that cannot; what it
// starts with (the person's default, else the project's, else Claude Code with Anthropic); the models
// it lists; what the run is ordered with (no model when left at the runner's default); the Runners
// page naming each runner's engines; and the Polish of all of it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';
import type { AgentModel } from '../../../../web/src/bindings/AgentModel.ts';
import type { AgentRunDefaults } from '../../../../web/src/bindings/AgentRunDefaults.ts';
import type { AgentRunner } from '../../../../web/src/bindings/AgentRunner.ts';
import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import {
  FALLBACK_CHOICE,
  choiceBody,
  engineModels,
  engineTakesModel,
  enginesText,
  pairOptions,
  pairsAsEngines,
  pickablePairs,
  seedChoice,
  skippedPhrase,
  type PairOption,
} from '../../web/engines.ts';
import { polish } from '../../web/pl.ts';

const server = serverTranslator(exact, patterns);

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { EngineFields } = await import('../../web/engine-fields.tsx');
const { runnerWorkText } = await import('../../web/runner-work.ts');

const ME = 1;
const PAIRS = pickablePairs(undefined);

function runner(fields: Partial<AgentRunner>): AgentRunner {
  return {
    id: 'desk',
    name: 'Desk',
    userId: ME,
    kinds: ['implement', 'review'],
    projects: null,
    version: '0.6.0',
    lastSeenAt: '2026-12-10T10:00:00Z',
    online: true,
    interactive: true,
    pinnedOnly: false,
    shared: false,
    engines: [{ engine: 'claude-code', providers: ['anthropic'] }],
    ...fields,
  };
}

const cloud = runner({
  id: 'cloud',
  name: 'Cloud',
  userId: 9,
  interactive: false,
  shared: true,
  engines: [
    { engine: 'claude-code', providers: ['anthropic', 'zai', 'openrouter'] },
    { engine: 'codex', providers: ['openai'] },
  ],
});

const keys = (...names: string[]) => ['anthropic_api_key', 'openai_api_key', 'openrouter_api_key', 'zai_api_key'].map((name) => ({ name, set: names.includes(name) }));

function options(change: Partial<Parameters<typeof pairOptions>[0]> = {}): PairOption[] {
  return pairOptions({ pairs: PAIRS, runners: [], kind: 'implement', projectKey: 'WEB', userId: ME, chosen: null, shared: false, keys: keys(), ...change });
}

function of(list: PairOption[], engine: string, provider: string): PairOption {
  const found = list.find((option) => option.engine === engine && option.provider === provider);
  assert.ok(found, `${engine}/${provider}`);

  return found;
}

test('with no runner connected only Claude Code with Anthropic can be picked, and the run waits in the queue as today', () => {
  const none = options();

  assert.deepEqual(
    none.map((option) => [option.engine, option.provider, option.available]),
    [
      ['claude-code', 'anthropic', true],
      ['claude-code', 'zai', false],
      ['claude-code', 'openrouter', false],
      ['codex', 'openai', false],
      ['codex-login', 'openai', false],
    ],
  );
  assert.deepEqual(of(none, 'codex', 'openai').reason, {
    phrase: 'No connected runner that works on this project offers {engine} with {provider}.',
    values: { engine: 'Codex', provider: 'OpenAI' },
    fix: 'runners',
  });
  // While the runners load, nothing is held back.
  assert.ok(options({ runners: null }).every((option) => option.available));
});

test('a pair the team’s runner offers needs the person’s key for its provider, and their own runner needs none', () => {
  const without = options({ runners: [runner({}), cloud], keys: keys('anthropic_api_key') });

  assert.equal(of(without, 'claude-code', 'anthropic').available, true);
  assert.deepEqual(of(without, 'codex', 'openai').reason, {
    phrase: 'The team’s runner offers it with your own {provider} key, which you have not stored yet.',
    values: { engine: 'Codex', provider: 'OpenAI' },
    fix: 'keys',
  });
  assert.equal(of(options({ runners: [runner({}), cloud], keys: keys('openai_api_key') }), 'codex', 'openai').available, true);
  // The person's own runner that announces Codex works with their own sign-in.
  const own = runner({ engines: [{ engine: 'codex', providers: ['openai'] }] });
  assert.equal(of(options({ runners: [own], keys: keys() }), 'codex', 'openai').available, true);
  // Keys not known yet hold nothing back.
  assert.equal(of(options({ runners: [cloud], keys: undefined }), 'claude-code', 'zai').available, true);
});

test('a runner that would not be offered the run does not count: offline, pinned, another project or kind, somebody else’s', () => {
  const codex = [{ engine: 'codex' as const, providers: ['openai' as const] }];
  const takes = (extra: Partial<AgentRunner>) => of(options({ runners: [runner({ engines: codex, ...extra })] }), 'codex', 'openai').available;

  assert.equal(takes({ online: false }), false);
  assert.equal(takes({ pinnedOnly: true }), false);
  assert.equal(takes({ projects: ['SHOP'] }), false);
  assert.equal(takes({ kinds: ['review'] }), false);
  assert.equal(takes({ projects: ['web'] }), true, 'project keys match whatever their case');

  // Somebody else's own runner takes it only when anyone's may.
  const theirs = runner({ id: 'theirs', userId: 5, engines: codex });
  assert.deepEqual(of(options({ runners: [theirs] }), 'codex', 'openai').reason?.phrase, 'Only other people’s runners offer it. Tick “Let anyone’s runner take it, not only mine” to let one of them take it.');
  assert.equal(of(options({ runners: [theirs], shared: true }), 'codex', 'openai').available, true);
});

test('Codex on the person’s own sign-in is offered only by their own desktop app, needs no key, and never by anyone else’s computer', () => {
  const signIn = [{ engine: 'codex-login' as const, providers: ['openai' as const] }];
  const reason = {
    phrase: '{engine} runs only on your own desktop app, once you sign in to Codex there (Settings → Codex).',
    values: { engine: 'Codex (ChatGPT)', provider: 'OpenAI' },
    fix: null,
  };

  // Their own desktop that announces it: available, with no key stored at all.
  assert.equal(of(options({ runners: [runner({ engines: signIn })], keys: keys() }), 'codex-login', 'openai').available, true);
  // Somebody else's computer, even when anyone's runner may take the run: never.
  const theirs = runner({ id: 'theirs', userId: 5, engines: signIn });
  assert.deepEqual(of(options({ runners: [theirs], shared: true }), 'codex-login', 'openai').reason, reason);
  // A runner nobody sits at (which the server would not let announce it anyway), or none at all.
  const service = runner({ id: 'service', interactive: false, engines: signIn });
  assert.deepEqual(of(options({ runners: [service] }), 'codex-login', 'openai').reason, reason);
  assert.deepEqual(of(options(), 'codex-login', 'openai').reason, reason);
  // It takes OpenAI's models, as Codex with a key does.
  assert.equal(engineTakesModel('codex-login', 'openai', 'gpt-6.2-sol'), true);
  assert.equal(engineTakesModel('codex-login', 'openai', 'openai/gpt-6.2-sol'), false);
  assert.ok(polish[reason.phrase]);
});

test('a runner the run is sent to by name must announce the pair, and the team’s needs the key', () => {
  const sentToDesk = options({ runners: [runner({}), cloud], chosen: runner({}) });

  assert.equal(of(sentToDesk, 'claude-code', 'anthropic').available, true);
  assert.deepEqual(of(sentToDesk, 'codex', 'openai').reason, {
    phrase: '{name} does not offer {engine} with {provider}.',
    values: { engine: 'Codex', provider: 'OpenAI', name: 'Desk' },
    fix: null,
  });

  const sentToCloud = options({ runners: [cloud], chosen: cloud, keys: keys('zai_api_key') });
  assert.equal(of(sentToCloud, 'claude-code', 'zai').available, true);
  assert.equal(of(sentToCloud, 'claude-code', 'anthropic').reason?.phrase, '{name} is the team’s runner and works with your own {provider} key, which you have not stored yet.');
  // Even Claude Code with Anthropic, when the runner named does not announce it.
  const codexOnly = runner({ id: 'cx', engines: [{ engine: 'codex', providers: ['openai'] }] });
  assert.equal(of(options({ runners: [codexOnly], chosen: codexOnly }), 'claude-code', 'anthropic').available, false);
});

const zaiChoice = { engine: 'claude-code' as const, provider: 'zai' as const, model: 'glm-5.4' };
const codexChoice = { engine: 'codex' as const, provider: 'openai' as const, model: null };

test('the picker starts with the person’s default, else the project’s, else Claude Code with Anthropic', () => {
  const everything = options({ runners: [cloud], keys: keys('anthropic_api_key', 'openai_api_key', 'zai_api_key', 'openrouter_api_key') });

  assert.deepEqual(seedChoice({ personal: zaiChoice, project: codexChoice }, everything), { choice: zaiChoice, skipped: [] });
  assert.deepEqual(seedChoice({ personal: null, project: codexChoice }, everything), { choice: codexChoice, skipped: [] });
  assert.deepEqual(seedChoice({ personal: null, project: null }, everything), { choice: FALLBACK_CHOICE, skipped: [] });
  assert.deepEqual(seedChoice(undefined, everything), { choice: FALLBACK_CHOICE, skipped: [] });
});

test('a default that cannot be picked now is passed over, and the picker says so', () => {
  // Only Codex keys: the Z.AI default of the person cannot run on the team's runner.
  const codexOnly = options({ runners: [cloud], keys: keys('openai_api_key') });

  assert.deepEqual(seedChoice({ personal: zaiChoice, project: codexChoice }, codexOnly), { choice: codexChoice, skipped: [{ source: 'personal', choice: zaiChoice }] });
  const nothing = seedChoice({ personal: zaiChoice, project: codexChoice }, options());
  assert.deepEqual(nothing.choice, FALLBACK_CHOICE);
  assert.deepEqual(
    nothing.skipped.map((skipped) => skipped.source),
    ['personal', 'project'],
  );
  assert.equal(skippedPhrase(nothing.skipped[0]), 'Your default, {pair}, cannot be picked right now, so the next one is filled in.');
  assert.equal(skippedPhrase(nothing.skipped[1]), 'This project’s default, {pair}, cannot be picked right now, so the next one is filled in.');
});

const model = (id: string): AgentModel => ({ id, name: id, inputPrice: 1, outputPrice: 2, contextLength: null, supportsTools: true, created: null, pricesAsOf: null });

test('the model list holds only what the engine can use with the provider, as the runner checks it', () => {
  assert.equal(engineTakesModel('claude-code', 'zai', 'glm-5.4'), true);
  assert.equal(engineTakesModel('claude-code', 'zai', 'claude-opus-5-5'), false);
  assert.equal(engineTakesModel('claude-code', 'openrouter', 'anthropic/claude-sonnet-5.5'), true);
  assert.equal(engineTakesModel('claude-code', 'openrouter', 'openai/gpt-6.2-sol'), false);
  assert.equal(engineTakesModel('claude-code', 'anthropic', 'claude-opus-5-5'), true);
  assert.equal(engineTakesModel('codex', 'openai', 'gpt-6.2-sol'), true);
  assert.equal(engineTakesModel('codex', 'anthropic', 'claude-opus-5-5'), false, 'not a pair');

  const catalog = [model('anthropic/claude-sonnet-5.5'), model('openai/gpt-6.2-sol'), model('google/gemini-4')];
  assert.deepEqual(
    engineModels('claude-code', 'openrouter', catalog).map((each) => each.id),
    ['anthropic/claude-sonnet-5.5'],
  );
});

const defaults: AgentRunDefaults = {
  personal: null,
  project: null,
  resolved: FALLBACK_CHOICE,
  source: 'organization',
  pairs: [
    { engine: 'claude-code', provider: 'anthropic', defaultModel: 'claude-sonnet-5-5' },
    { engine: 'claude-code', provider: 'openrouter', defaultModel: 'anthropic/claude-sonnet-5.5' },
    { engine: 'claude-code', provider: 'zai', defaultModel: 'glm-5.4' },
    { engine: 'codex', provider: 'openai', defaultModel: 'gpt-6.2-sol' },
  ],
};

test('a run left at the runner’s default model names none, so the runner keeps choosing its own; a model picked is named', () => {
  // Left at the default entry: no model, even with the server's pair defaults loaded in the dialog
  // (passed as the dialog once did), so the runner's own default (its setting for Anthropic, the
  // engine's own for Codex) is not overridden by the organization's.
  const withPairs = choiceBody as (choice: typeof FALLBACK_CHOICE, loaded?: AgentRunDefaults) => ReturnType<typeof choiceBody>;
  assert.deepEqual(withPairs(FALLBACK_CHOICE, defaults), { engine: 'claude-code', provider: 'anthropic', model: null });
  assert.deepEqual(withPairs(codexChoice, defaults), { engine: 'codex', provider: 'openai', model: null });
  assert.deepEqual(withPairs({ engine: 'claude-code', provider: 'zai', model: null }, defaults), { engine: 'claude-code', provider: 'zai', model: null });
  // A model picked in the dialog is named.
  assert.deepEqual(choiceBody({ ...FALLBACK_CHOICE, model: 'claude-opus-5-5' }), { engine: 'claude-code', provider: 'anthropic', model: 'claude-opus-5-5' });
  // A saved default that names a model is honoured: the picker starts from it, and the run names it.
  const everything = options({ runners: [cloud], keys: keys('anthropic_api_key', 'openai_api_key', 'zai_api_key', 'openrouter_api_key') });
  const { choice } = seedChoice({ personal: zaiChoice, project: null }, everything);
  assert.deepEqual(choiceBody(choice), { engine: 'claude-code', provider: 'zai', model: 'glm-5.4' });
  assert.deepEqual(
    pickablePairs(defaults).map((pair) => `${pair.engine}/${pair.provider}`),
    ['claude-code/anthropic', 'claude-code/openrouter', 'claude-code/zai', 'codex/openai'],
  );
});

test('the dialog shows a pair that cannot be picked greyed out with the reason, and the pair’s default model', () => {
  const markup = render(
    h(EngineFields, {
      name: 'test',
      pairs: pickablePairs(defaults),
      options: options({ runners: [cloud], keys: keys('anthropic_api_key') }),
      value: FALLBACK_CHOICE,
      onChange: () => undefined,
      defaultModel: 'claude-sonnet-5-5',
      models: [model('claude-sonnet-5-5'), model('claude-opus-5-5')],
      modelsError: null,
    }),
  );

  assert.match(markup, />Claude Code</);
  assert.match(markup, />Codex</);
  assert.match(markup, /agents-where agents-where-off/);
  assert.match(markup, /The team’s runner offers it with your own Z\.AI key, which you have not stored yet\./);
  // The default entry is the runner's, with the model it likely gets.
  assert.match(markup, /The runner’s default \(claude-sonnet-5-5\)/);
  // The pair picked stays selectable; the others that cannot be picked are disabled.
  assert.equal((markup.match(/type="radio"[^>]*disabled=""/g) ?? []).length, 2, markup);
});

/** The picker's markup for the choice shown, with `options` deciding what can be picked. */
function pickerMarkup(value: typeof FALLBACK_CHOICE, list: PairOption[]): string {
  return render(
    h(EngineFields, { name: 'test', pairs: pickablePairs(defaults), options: list, value, onChange: () => undefined, defaultModel: undefined, models: [], modelsError: null }),
  );
}

test('a pair that cannot be picked carries the link to where it is put right', () => {
  // The team's runner offers Z.AI, but the person's key is missing: the way to Settings → My keys.
  assert.match(pickerMarkup(FALLBACK_CHOICE, options({ runners: [cloud], keys: keys('anthropic_api_key') })), /href="\/settings\/keys"[^>]*>Add it in Settings → My keys</);
  // No connected runner offers it: the way to the runners.
  assert.match(pickerMarkup(FALLBACK_CHOICE, options()), /href="\/runners"[^>]*>See the runners</);
});

test('the reason of the pair picked is not given twice: the dialog gives it under the picker', () => {
  // Only Z.AI is held back: the person has every other key.
  const blocked = options({ runners: [cloud], keys: keys('anthropic_api_key', 'openrouter_api_key', 'openai_api_key') });

  assert.equal(of(blocked, 'claude-code', 'zai').available, false);
  assert.match(pickerMarkup(FALLBACK_CHOICE, blocked), /Z\.AI key, which you have not stored yet/);
  assert.doesNotMatch(pickerMarkup(zaiChoice, blocked), /which you have not stored yet/);
  // The other pairs that cannot be picked still give theirs.
  assert.match(pickerMarkup(zaiChoice, options()), /No connected runner that works on this project offers Claude Code with OpenRouter\./);
});

test('the engine and provider radios sit in no outer label, and each group is named by its caption', () => {
  const markup = pickerMarkup(FALLBACK_CHOICE, options({ runners: [cloud], keys: keys('anthropic_api_key') }));
  let depth = 0;
  let deepest = 0;

  // A label in a label ties the first radio to both, so a click on the caption picked it.
  for (const tag of markup.matchAll(/<(\/?)label\b/g)) {
    depth += tag[1] ? -1 : 1;
    deepest = Math.max(deepest, depth);
  }

  assert.equal(deepest, 1, markup);

  const groups = [...markup.matchAll(/role="radiogroup"[^>]*aria-labelledby="([^"]+)"[^>]*aria-describedby="([^"]+)"/g)];
  assert.equal(groups.length, 2, markup);

  for (const [, labelledBy, describedBy] of groups) {
    assert.match(markup, new RegExp(`id="${labelledBy}"`));
    assert.match(markup, new RegExp(`id="${describedBy}"`));
  }

  assert.match(markup, /id="test-engine-label"[^>]*>Engine</);
  assert.match(markup, /id="test-provider-label"[^>]*>Model provider</);
  // The model keeps its own field.
  assert.match(markup, /class="field-label">Model</);
});

test('the Runners page names the engines each runner announced', () => {
  assert.deepEqual(pairsAsEngines(['claude-code/anthropic', 'claude-code/zai', 'codex/openai', 'own-loop/anthropic', 'codex/mistral']), [
    { engine: 'claude-code', providers: ['anthropic', 'zai'] },
    { engine: 'codex', providers: ['openai'] },
  ]);
  assert.equal(enginesText(cloud.engines), 'Claude Code (Anthropic, Z.AI, OpenRouter), Codex (OpenAI)');
  assert.equal(runnerWorkText({ what: ['implement', 'review'], engines: ['claude-code/anthropic', 'codex/openai'] }), 'Agent runs: implement, review · engines: Claude Code (Anthropic), Codex (OpenAI)');
  assert.equal(runnerWorkText({ what: ['implement'], engines: [] }), 'Agent runs: implement');
});

test('every phrase of the picker and of the defaults has its Polish, with the same placeholders', () => {
  const phrases = [
    'Engine and model',
    'The program the runner carries the run out with.',
    'Whose models the engine uses, and whose key pays for them.',
    'Only the models the engine can use with this provider are listed.',
    '{name} does not offer {engine} with {provider}.',
    '{name} is the team’s runner and works with your own {provider} key, which you have not stored yet.',
    'The team’s runner offers it with your own {provider} key, which you have not stored yet.',
    'Only other people’s runners offer it. Tick “Let anyone’s runner take it, not only mine” to let one of them take it.',
    'No connected runner that works on this project offers {engine} with {provider}.',
    '{engine} runs only on your own desktop app, once you sign in to Codex there (Settings → Codex).',
    'Your default, {pair}, cannot be picked right now, so the next one is filled in.',
    'This project’s default, {pair}, cannot be picked right now, so the next one is filled in.',
    'Filled in from your default.',
    'Filled in from this project’s default.',
    'See the runners',
    'engines: {engines}',
    'Your default for runs in code',
    'Default for runs in code',
    'Set: {pair}',
    'Not set.',
    'Remove the default',
    'Default removed',
    'Engine',
    'Model provider',
    'The runner’s default',
  ];
  const holes = (text: string) => [...text.matchAll(/\{\w+\}/g)].map((found) => found[0]).sort();

  for (const phrase of phrases) {
    assert.ok(polish[phrase], `no Polish for ${phrase}`);
    assert.deepEqual(holes(polish[phrase]), holes(phrase), phrase);
  }

  // A runner's name is quoted, as in the other phrases that name it, and a key not stored yet is said one way.
  assert.ok(polish['{name} does not offer {engine} with {provider}.'].startsWith('„{name}”'));

  for (const phrase of ['{name} is the team’s runner and works with your own {provider} key, which you have not stored yet.', 'The team’s runner offers it with your own {provider} key, which you have not stored yet.']) {
    assert.match(polish[phrase], /którego jeszcze nie zapisano\.$/, phrase);
  }

  // The checkbox the reason names is the one the dialog shows.
  assert.match(polish['Only other people’s runners offer it. Tick “Let anyone’s runner take it, not only mine” to let one of them take it.'], new RegExp(polish['Let anyone’s runner take it, not only mine']));
  assert.equal(
    server.translate('claude-opus-5-5 is not a model the Claude Code engine can use with Z.AI'),
    'claude-opus-5-5 nie jest modelem, którego silnik Claude Code może użyć u dostawcy Z.AI',
  );
});

test('the launch form orders the run with the pair picked, holds Start for one that cannot be picked, and the Runners page uses the engines', () => {
  const dialog = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');
  const module = readFileSync(new URL('../../web/index.tsx', import.meta.url), 'utf8');

  // What the run is ordered with is what the picker shows: the engine, the provider, and the model when one is picked.
  assert.ok(dialog.includes('...(inCode ? choiceBody(choice) : {})'));
  // A pair that cannot be picked (no runner offers it, or the key is missing) keeps Start disabled.
  assert.ok(dialog.includes('const blocked = inCode && pickedOption !== undefined && !pickedOption.available;'));
  // So does a run sent to a runner that would not know where to work (TEAM-227).
  assert.ok(dialog.includes('disabled={busy || incomplete(verification) || needsInstructions || blocked || (homeless && !!chosen)}'));
  // The options come from the runners, the person's keys and the runner chosen.
  assert.ok(dialog.includes('pairOptions({ pairs, runners: runners.data ?? null, kind: preset.kind, projectKey, userId: user.id, chosen, shared, keys: keys.data })'));
  assert.ok(module.includes('runnerWork: runnerWorkText'));
});
