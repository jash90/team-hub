// A model key per provider (TEAM-34): the launch form checks the key of the run's provider, not
// the Anthropic one by name, and what the server says about keys comes out in Polish.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import type { PersonalKeyState } from '../../../../web/src/bindings/PersonalKeyState.ts';
import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { hasModelKey, modelKeyName } from '../../web/engines.ts';
import { polish } from '../../web/pl.ts';

const server = serverTranslator(exact, patterns);

function key(name: string, set: boolean): PersonalKeyState {
  return { name, label: name, hint: '', set, tail: set ? '…0001' : null, updatedAt: null };
}

test('each provider has its own key name, as the server names it', () => {
  assert.equal(modelKeyName('anthropic'), 'anthropic_api_key');
  assert.equal(modelKeyName('openai'), 'openai_api_key');
  assert.equal(modelKeyName('openrouter'), 'openrouter_api_key');
  assert.equal(modelKeyName('zai'), 'zai_api_key');

  // The same names as `AgentProvider::personal_key` in the Rust source.
  const types = readFileSync(new URL('../../src/types.rs', import.meta.url), 'utf8');

  for (const [variant, name] of [['Anthropic', 'anthropic_api_key'], ['OpenAi', 'openai_api_key'], ['OpenRouter', 'openrouter_api_key'], ['Zai', 'zai_api_key']]) {
    assert.ok(types.includes(`Self::${variant} => "${name}"`), `${variant} → ${name}`);
  }
});

test('the check uses the key of the run’s provider, not the Anthropic one', () => {
  const onlyAnthropic = [key('anthropic_api_key', true), key('zai_api_key', false)];
  const onlyZai = [key('anthropic_api_key', false), key('zai_api_key', true)];

  assert.equal(hasModelKey(onlyAnthropic, { engine: 'claude-code', provider: null }), true);
  assert.equal(hasModelKey(onlyAnthropic, { engine: 'claude-code', provider: 'zai' }), false);
  assert.equal(hasModelKey(onlyZai, { engine: 'claude-code', provider: 'zai' }), true);
  assert.equal(hasModelKey(onlyZai, { engine: 'claude-code', provider: null }), false);
  // Codex with no provider asked is OpenAI.
  assert.equal(hasModelKey([key('openai_api_key', true)], { engine: 'codex', provider: null }), true);
  assert.equal(hasModelKey(onlyAnthropic, { engine: 'codex', provider: 'openai' }), false);
  // Codex on the person's own sign-in needs no key: only their own desktop app takes it (TEAM-100).
  assert.equal(hasModelKey(onlyAnthropic, { engine: 'codex-login', provider: 'openai' }), true);
  // While the keys load nothing is held back.
  assert.equal(hasModelKey(undefined, { engine: 'claude-code', provider: 'zai' }), true);

  const source = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');
  // Since TEAM-39 the launch form asks about the provider picked, through `pairOptions`.
  const picker = readFileSync(new URL('../../web/engines.ts', import.meta.url), 'utf8');

  assert.ok(!source.includes("'anthropic_api_key'"), 'no key is looked up by a fixed name');
  assert.ok(source.includes('keys: keys.data'), 'the launch form hands the person’s keys to the picker');
  assert.ok(picker.includes('chosen.shared && !hasKeyFor(keys, provider)'), 'the picker asks about the provider picked');
});

test('the launch form names the provider whose key is missing, in Polish', () => {
  const missing = '{name} is the team’s runner and works with your own {provider} key, which you have not stored yet.';
  // The reason the picker gives for a pair the team's runner named cannot run without the key (TEAM-39).
  const source = readFileSync(new URL('../../web/engines.ts', import.meta.url), 'utf8');

  assert.ok(source.includes(`phrase: '${missing}'`));
  assert.equal(
    polish[missing].replace('{name}', 'Cloud').replace('{provider}', 'Anthropic'),
    '„Cloud” to runner zespołu i pracuje na Twoim własnym kluczu Anthropic, którego jeszcze nie zapisano.',
  );
});

test('the refusal names the provider and where to set the key, in Polish', () => {
  for (const [provider, polishName] of [['Anthropic', 'Anthropic'], ['Z.AI', 'Z.AI'], ['OpenRouter', 'OpenRouter'], ['OpenAI', 'OpenAI']]) {
    assert.equal(
      server.translate(`A shared runner works with your own model key; add your ${provider} API key in Settings → My keys first`),
      `Wspólny runner pracuje na Twoim własnym kluczu modelu; najpierw dodaj swój klucz API ${polishName} w Ustawienia → Moje klucze`,
    );
  }
});

test('every key the agents module declares has a Polish label and hint', () => {
  // The label and hint literals of `personal_keys` in the Rust source, which GET /api/me/keys
  // returns as they are: an edit to one of them must come with its Polish entry.
  const lib = readFileSync(new URL('../../src/lib.rs', import.meta.url), 'utf8');
  const body = lib.slice(lib.indexOf('fn personal_keys('), lib.indexOf('fn run_requester('));
  const declared = [...body.matchAll(/key\(\s*AgentProvider::(\w+),\s*"([^"\\]*)",\s*"([^"\\]*)",?\s*\)/g)];

  assert.equal(declared.length, (body.match(/key\(\s*AgentProvider::/g) ?? []).length, 'every key(…) call is read');
  assert.deepEqual(declared.map(([, variant]) => variant), ['Anthropic', 'OpenAi', 'OpenRouter', 'Zai']);

  for (const [, , label, hint] of declared) {
    assert.ok(exact[label], label);
    assert.ok(exact[hint], hint);
    assert.notEqual(server.translate(label), label);
    assert.notEqual(server.translate(hint), hint);
  }
});
