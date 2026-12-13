// A provider and model per activity (TEAM-12): which activities the settings list, whom each asks,
// what a change of one saves, the note when its provider lost its key, what "Refresh prices" says
// in each case, and that every new phrase has its Polish.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';
import type { AgentSettings } from '../../../../web/src/bindings/AgentSettings.ts';
import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { ACTIVITIES, activityChange, activityEntry, activityOfKind, activityProvider, allowedModels, assignableProviders, fallbackPhrase, providerAllowed, serverState } from '../../web/activities.ts';
import { refreshPhrase } from '../../web/models.ts';
import { polish } from '../../web/pl.ts';

const server = serverTranslator(exact, patterns);

// The shared controls listen to the browser when they load: give the bare window of `render.ts`
// what they reach for. React is imported only now, once `render.ts` takes `web/`'s packages.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { ActivityModels } = await import('../../web/settings.tsx');

const luna = { id: 'gpt-6-luna', name: 'GPT-6 Luna', inputPrice: 0.1, outputPrice: 0.5, contextLength: null, supportsTools: true, created: null, pricesAsOf: null };
const sonnet = { ...luna, id: 'claude-sonnet-5-5', name: 'Claude Sonnet 5.5', inputPrice: 2, outputPrice: 10 };

function settings(change: Partial<AgentSettings> = {}): AgentSettings {
  return {
    keyConfigured: true,
    keyHint: null,
    apiUrl: 'https://api.anthropic.com',
    defaultModel: 'claude-sonnet-5-5',
    models: [sonnet],
    provider: 'anthropic',
    providers: [
      { id: 'anthropic', name: 'Anthropic', keyConfigured: true, keyHint: null, apiUrl: 'https://api.anthropic.com', defaultModel: 'claude-sonnet-5-5', models: [sonnet] },
      { id: 'openai', name: 'OpenAI', keyConfigured: true, keyHint: null, apiUrl: 'https://api.openai.com/v1', defaultModel: 'gpt-6.2-sol', models: [luna] },
      { id: 'openrouter', name: 'OpenRouter', keyConfigured: false, keyHint: null, apiUrl: 'https://openrouter.ai/api/v1', defaultModel: 'anthropic/claude-sonnet-5.5', models: [] },
      { id: 'zai', name: 'Z.AI', keyConfigured: false, keyHint: null, apiUrl: 'https://api.z.ai/api/paas/v4', defaultModel: 'glm-5.4', models: [] },
    ],
    serverKinds: ['refine', 'summarize'],
    monthlyCapUsd: null,
    spentThisMonthUsd: 0,
    serverStatus: 'ready',
    exploreKeyToRunners: false,
    activityModels: ACTIVITIES.map((activity) => ({ activity, provider: null, model: null, effectiveProvider: 'anthropic', effectiveModel: 'claude-sonnet-5-5', fallsBack: false, ready: true })),
    ...change,
  };
}

test('the activities are the server’s kinds of run and explorations; work in code is none of them', () => {
  assert.deepEqual(ACTIVITIES, ['refine', 'breakdown', 'summarize', 'triage', 'custom', 'intake', 'explore']);
  assert.equal(activityOfKind('summarize'), 'summarize');
  assert.equal(activityOfKind('implement'), null);
  assert.equal(activityOfKind('review'), null);
});

test('a run of an activity is offered the models of the activity’s provider, with its model as the default', () => {
  const assigned = settings({
    activityModels: settings().activityModels.map((entry) =>
      entry.activity === 'summarize' ? { ...entry, provider: 'openai', model: 'gpt-6-luna', effectiveProvider: 'openai', effectiveModel: 'gpt-6-luna' } : entry,
    ),
  });
  const summary = activityProvider(assigned, 'summarize');

  assert.deepEqual([summary.provider.id, summary.provider.models, summary.model, summary.ready, summary.own], ['openai', [luna], 'gpt-6-luna', true, true]);
  assert.equal(activityProvider(assigned, 'refine').provider.id, 'anthropic', 'one left alone asks the default');
  assert.equal(activityProvider(assigned, 'refine').own, false, 'its default is the organization’s');
  const lost = settings({
    activityModels: settings().activityModels.map((entry) => (entry.activity === 'summarize' ? { ...entry, provider: 'openrouter', model: null, fallsBack: true } : entry)),
  });
  assert.equal(activityProvider(lost, 'summarize').own, false, 'one whose provider lost its key asks the organization’s default');
  // A server from before TEAM-12 lists no activities: every one asks the default.
  const older = { ...settings() } as Partial<AgentSettings>;
  delete older.activityModels;
  assert.deepEqual(activityEntry(older as AgentSettings, 'triage'), {
    activity: 'triage',
    provider: null,
    model: null,
    effectiveProvider: 'anthropic',
    effectiveModel: 'claude-sonnet-5-5',
    fallsBack: false,
    ready: true,
    refusal: null,
  });
});

test('what the administrator of the instance does not allow is not offered, and the server says why it takes nothing', () => {
  const limits = { aiOff: false, allowedProviders: ['anthropic'], allowedModels: { anthropic: ['claude-haiku-5-5'] }, monthlyCeilingUsd: null };
  const limited = settings({ limits });
  assert.deepEqual(assignableProviders(limited, activityEntry(limited, 'custom')).map((provider) => provider.id), ['anthropic']);
  assert.equal(providerAllowed(limited, 'openai'), false);
  assert.deepEqual(allowedModels(limited, 'anthropic'), ['claude-haiku-5-5']);
  assert.equal(allowedModels(limited, 'openai'), null, 'a provider left out of the lists may use every model');
  assert.equal(providerAllowed(settings(), 'openai'), true, 'a server from before the limits allows everything');

  const refusal = 'The administrator of this instance does not allow the model claude-sonnet-5-5 of Anthropic in this organization';
  const held = settings({ limits, activityModels: settings().activityModels.map((entry) => ({ ...entry, ready: false, refusal })) });
  assert.equal(serverState(held), 'not_allowed');
  assert.equal(serverState(settings({ limits: { ...limits, aiOff: true } })), 'ai_off');
});

test('only a provider with a key is offered, and the one assigned stays shown once its key is gone', () => {
  const plain = activityEntry(settings(), 'custom');
  assert.deepEqual(
    assignableProviders(settings(), plain).map((provider) => provider.id),
    ['anthropic', 'openai'],
  );

  const lost = { ...plain, provider: 'openrouter' as const, fallsBack: true };
  assert.deepEqual(
    assignableProviders(settings(), lost).map((provider) => provider.id),
    ['anthropic', 'openai', 'openrouter'],
  );
  assert.equal(fallbackPhrase(plain), null);
  assert.equal(polish[fallbackPhrase(lost) ?? ''].replace('{provider}', 'OpenRouter').replace('{model}', 'Anthropic · Claude Sonnet 5.5'), 'Dostawca OpenRouter nie ma już klucza, więc ta czynność korzysta z domyślnego modelu organizacji: Anthropic · Claude Sonnet 5.5.');
});

test('the settings row of an activity whose provider lost its key says so, and its controls name what they hold', () => {
  const lost = settings({
    activityModels: settings().activityModels.map((entry) => (entry.activity === 'explore' ? { ...entry, provider: 'openrouter', fallsBack: true } : entry)),
  });
  const section = render(h(ActivityModels, { settings: lost, admin: true, onSaved: () => undefined }));

  const notes = [...section.matchAll(/<p class="agents-hold">.*?<\/p>/g)].map((match) => match[0]);
  assert.equal(notes.length, 1, section);
  assert.match(notes[0], /OpenRouter has no key any more, so this uses the organization’s default: Anthropic · Claude Sonnet 5\.5\./);
  // The provider picker says which provider it holds, and that one has no key now (not "yet").
  assert.match(section, /aria-label="Explorations: provider: OpenRouter \(no key\)"/);
  assert.match(section, /aria-label="Refine description: provider: Organization’s default"/);
  // The model picker's empty entry is OpenRouter's default model, not the organization's.
  assert.match(section, /aria-label="Explorations: model: OpenRouter’s default \(anthropic\/claude-sonnet-5\.5\)"/);
  assert.doesNotMatch(section, /Organization default/);

  assert.doesNotMatch(render(h(ActivityModels, { settings: settings(), admin: true, onSaved: () => undefined })), /agents-hold/);
  assert.equal(polish['This activity’s default'], 'Domyślny model tej czynności');
});

test('the consent to hand runners a key sits on the Explorations row and names the provider whose key goes (TEAM-12)', () => {
  const toOpenAi = settings({
    exploreKeyToRunners: true,
    activityModels: settings().activityModels.map((entry) => (entry.activity === 'explore' ? { ...entry, provider: 'openai', effectiveProvider: 'openai', effectiveModel: 'gpt-6-luna' } : entry)),
  });
  const section = render(h(ActivityModels, { settings: toOpenAi, admin: true, onSaved: () => undefined }));
  const toggles = [...section.matchAll(/<label class="check">.*?<\/label>/g)].map((match) => match[0]);

  assert.equal(toggles.length, 1, section);
  assert.match(toggles[0], /type="checkbox"[^>]*checked/);
  assert.match(toggles[0], /Hand the OpenAI key to the runners of explorations/);
  assert.match(section, /in plain text, to the runner of each exploration/);
  // Only an owner agrees; the server's own panel no longer holds it.
  assert.doesNotMatch(render(h(ActivityModels, { settings: toOpenAi, admin: false, onSaved: () => undefined })), /runners of explorations/);
  assert.doesNotMatch(readFileSync(new URL('../../web/settings.tsx', import.meta.url), 'utf8'), /Hand this key/);
  assert.equal(polish['Hand the {provider} key to the runners of explorations'].replace('{provider}', 'OpenAI'), 'Przekazuj klucz OpenAI runnerom eksploracji');
});

test('what a row shows under its pickers sits in their column, not under the narrow activity name (TEAM-12)', () => {
  // The row is a two-column grid: a child the stylesheet does not place falls into the name's column.
  const lost = settings({
    activityModels: settings().activityModels.map((entry) => (entry.activity === 'explore' ? { ...entry, provider: 'openrouter', fallsBack: true } : entry)),
  });
  const section = render(h(ActivityModels, { settings: lost, admin: true, onSaved: () => undefined }));
  const children = new Set<string>();
  let depth = 0;
  let row: number | null = null;

  for (const [, closing, attributes, selfClosing] of section.matchAll(/<(\/?)[a-z0-9]+([^>]*?)(\/?)>/g)) {
    if (closing) {
      depth -= 1;
      row = row === depth ? null : row;
      continue;
    }

    const name = /class="([^" ]+)/.exec(attributes)?.[1];

    if (row !== null && depth === row + 1 && name) {
      children.add(name);
    }

    row = name === 'agents-activity' ? depth : row;
    depth += selfClosing ? 0 : 1;
  }

  const beside = [...children].filter((name) => name !== 'agents-activity-name' && name !== 'agents-activity-choice');
  assert.deepEqual(beside.sort(), ['agents-hold', 'field'], section);

  const styles = readFileSync(new URL('../../web/styles.css', import.meta.url), 'utf8');
  const placed = [...styles.matchAll(/([^{}]+)\{[^}]*grid-column:\s*2;[^}]*\}/g)].flatMap((match) => match[1].split(',').map((selector) => selector.trim()));
  assert.deepEqual(beside.filter((name) => !placed.includes(`.agents-activity > .${name}`)), []);
  assert.ok(placed.includes('.agents-activity > .error-note'));
});

test('a change of one activity saves only it; the organization’s default takes no model', () => {
  assert.deepEqual(activityChange('triage', 'openai', 'gpt-6-luna'), { activityModels: [{ activity: 'triage', provider: 'openai', model: 'gpt-6-luna' }] });
  assert.deepEqual(activityChange('triage', 'openai', null), { activityModels: [{ activity: 'triage', provider: 'openai', model: null }] });
  assert.deepEqual(activityChange('explore', null, 'gpt-6-luna'), { activityModels: [{ activity: 'explore', provider: null, model: null }] });
});

test('"Refresh prices" says what happened in each case, in Polish too', () => {
  assert.equal(refreshPhrase('listed'), null, 'a provider’s own list is never fetched');

  for (const outcome of ['fetched', 'throttled', 'busy', 'unreachable'] as const) {
    const phrase = refreshPhrase(outcome);
    assert.ok(phrase && polish[phrase], `${outcome}: ${phrase}`);
  }

  assert.match(refreshPhrase('throttled') ?? '', /less than a minute ago/);
  assert.match(refreshPhrase('unreachable') ?? '', /could not be reached/);
  assert.match(refreshPhrase('busy') ?? '', /Someone else/);
});

test('the activities section and the run dialog use the activity’s provider, and every new phrase has its Polish', () => {
  const settingsSource = readFileSync(new URL('../../web/settings.tsx', import.meta.url), 'utf8');
  const section = settingsSource.slice(settingsSource.indexOf('function ActivityModels'), settingsSource.indexOf('/** Runners: the programs'));
  const phrases = [...section.matchAll(/\bt\('((?:[^'\\]|\\.)+)'/g)].map((match) => match[1].replace(/\\'/g, "'"));

  assert.ok(phrases.includes('Model for each activity') && phrases.includes('Organization’s default'), `${phrases}`);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in polish)), []);
  assert.equal(polish['Model for each activity'], 'Model dla czynności');
  assert.equal(polish['Organization’s default'], 'Domyślny organizacji');

  const runs = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');
  const dialog = runs.slice(runs.indexOf('export function StartDialog'), runs.indexOf('export function RunnerLine'));
  assert.match(dialog, /activityProvider\(settings\.data, activity\)/);
  assert.match(dialog, /provider=\{asks\.provider\.id\}/);
  assert.match(readFileSync(new URL('../../web/intake.tsx', import.meta.url), 'utf8'), /activityProvider\(server, 'intake'\)/);
});

test('what the server says of an activity’s provider comes out in Polish', () => {
  assert.equal(
    server.translate('OpenAI has no key in this organization, so no activity can use it; add its key first'),
    'Organizacja nie ma klucza dostawcy OpenAI, więc żadna czynność nie może go używać; najpierw dodaj jego klucz',
  );
  assert.equal(server.translate("OpenAI has no key any more, so the organization's default model is used"), 'Dostawca OpenAI nie ma już klucza, więc używam domyślnego modelu organizacji');
});

test('the server takes runs while one of its kinds has a provider with a key, though the default has none', () => {
  const kinds = (change: (entry: AgentSettings['activityModels'][number]) => Partial<AgentSettings['activityModels'][number]>) =>
    settings().activityModels.map((entry) => ({ ...entry, ...change(entry) }));
  // OpenAI alone has a key, and every activity is given it: the default's "no key" is not the server's.
  const providers = settings().providers.map((provider) => (provider.id === 'anthropic' ? { ...provider, keyConfigured: false } : provider));
  const onOpenai = settings({ keyConfigured: false, serverStatus: 'no_key', providers, activityModels: kinds(() => ({ provider: 'openai', effectiveProvider: 'openai', effectiveModel: 'gpt-6.2-sol' })) });
  assert.equal(serverState(onOpenai), 'ready');

  // The cap stops them; with no provider of theirs keyed, there is no key.
  assert.equal(serverState({ ...onOpenai, activityModels: kinds(() => ({ provider: 'openai', effectiveProvider: 'openai', ready: false })) }), 'cap_reached');
  assert.equal(serverState(settings({ keyConfigured: false, serverStatus: 'no_key', providers, activityModels: kinds(() => ({ ready: false })) })), 'no_key');
  // A kind the server does not take does not count.
  const onlyExplore = kinds((entry) => (entry.activity === 'explore' ? { provider: 'openai', effectiveProvider: 'openai' } : { ready: false }));
  assert.equal(serverState(settings({ keyConfigured: false, serverStatus: 'no_key', providers, activityModels: onlyExplore })), 'no_key');
  // With no kind turned on, the default's status stands.
  assert.equal(serverState(settings({ serverKinds: [], serverStatus: 'cap_reached' })), 'cap_reached');
  assert.equal(serverState(settings()), 'ready');
});
