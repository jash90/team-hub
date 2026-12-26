// An organization's single sign-on as its owners set it up (`src/views/settings-sso.tsx`, TEAM-220).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The page pulls in the shared controls, which listen to the browser when they load: give the bare
// window of `render.ts` what they reach for.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { DomainsCard, ProviderCard, ReturnNote, WhatEnds, returnError } = await import('../src/views/settings-sso.tsx');
const { SettingsView } = await import('../src/views/settings.tsx');
const { SessionProvider } = await import('../src/session.tsx');
const { pl } = await import('../src/i18n/pl.ts');

type Settings = Parameters<typeof ProviderCard>[0]['data'];

const source = readFileSync(new URL('../src/views/settings-sso.tsx', import.meta.url), 'utf8');
const nothing = () => undefined;
const none: Settings = { callbackUrl: 'https://hub.example/api/sso/callback', issuer: null, clientId: null, clientSecretHint: null, testedAt: null, problem: null, domains: [] };
const entered: Settings = { ...none, issuer: 'https://login.acme.example', clientId: 'team-hub', clientSecretHint: '…711+' };
const tested: Settings = { ...entered, testedAt: '2026-01-01T00:00:00.000Z' };
const failed: Settings = { ...tested, problem: 'The identity provider gives no email address; add the email claim to the ID token there' };

const provider = (data: Settings, returned = '') => render(h(ProviderCard, { data, returned, onChanged: nothing }));
const domains = (mayVouch: boolean, verifiedAt: string | null) =>
  render(h(DomainsCard, { domains: [{ domain: 'acme.example', record: 'team-hub-verification=abc', verifiedAt }], mayVouch, onChanged: nothing }));
const settings = (boot: object, orgRole: string, tab = 'profile') => {
  const user = { id: 7, name: 'Olga', email: 'olga@acme.example', role: 'member', orgRole };
  const session = { boot: { user, users: [], modules: [], legal: {}, ...boot } as never, refresh: async () => undefined };

  return render(h(SessionProvider, session, h(SettingsView, { tab })));
};

test('the page is there for an owner while the server has it on, and nothing of it otherwise', () => {
  assert.match(settings({ sso: true }, 'owner'), /Single sign-on/);
  assert.doesNotMatch(settings({ sso: true }, 'member'), /Single sign-on/);
  assert.doesNotMatch(settings({}, 'owner', 'sso'), /Single sign-on/);
});

test('somebody back from the provider in an organization that is not theirs to set up reads what came of it', () => {
  const location = (globalThis as unknown as { window: { location: { search: string } } }).window.location;
  location.search = '?error=failed';

  try {
    const html = settings({ sso: true }, 'member', 'sso');
    assert.match(html, /The test could not be finished/);
    // The profile reads the address as well (its GitHub card): it waits until the address is clean.
    assert.doesNotMatch(html, /Your account/);
    assert.doesNotMatch(settings({}, 'member', 'sso'), /The test could not be finished/);
  } finally {
    location.search = '';
  }

  assert.match(settings({ sso: true }, 'member', 'sso'), /Your account/);
});

test('before a provider is entered there is nothing to test or to remove, and the secret is asked for', () => {
  const html = provider(none);

  assert.match(html, /https:\/\/hub\.example\/api\/sso\/callback/);
  assert.match(html, /Nobody can sign in this way yet/);
  assert.match(html, /<input[^>]*type="password"[^>]*required=""/);
  assert.doesNotMatch(html, /Test the sign-in|Remove the provider/);
});

test('a provider says whether its last test went through, and its secret stays unless another one is typed', () => {
  assert.match(provider(entered), /not tested yet/);
  assert.match(provider(entered), /A secret is stored \(…711\+\)/);
  assert.doesNotMatch(provider(entered), /<input[^>]*type="password"[^>]*required=""/);
  assert.match(provider(tested), />tested</);

  const html = provider(failed);
  assert.match(html, /the last test failed/);
  assert.match(html, /role="alert"[^]*gives no email address/);
  assert.match(html, /A test last went through/);
});

test('the return from the provider is said in words of the page', () => {
  assert.match(render(h(ReturnNote, { returned: '?sso=tested', data: tested })), /The test went through/);
  // The settings say what went wrong, now and later: the return adds nothing to it.
  assert.match(provider(failed, '?sso=problem'), /the last test failed/);
  assert.equal(provider(failed, '?sso=problem'), provider(failed));
  assert.match(render(h(ReturnNote, { returned: '?error=state', data: tested })), /not started in this browser session/);
  assert.equal(render(h(ReturnNote, { returned: '', data: tested })), '');
});

test('an address someone else wrote neither chooses the words nor says that a test went through', () => {
  assert.equal(render(h(ReturnNote, { returned: '?error=Sign%20in%20at%20https%3A%2F%2Fevil.example', data: tested })), '');
  assert.equal(render(h(ReturnNote, { returned: '?sso=tested', data: entered })), '');
  assert.equal(render(h(ReturnNote, { returned: '?sso=tested', data: failed })), '');
  assert.doesNotMatch(provider(tested, '?sso=problem'), /failed/);
});

test('every code the server sends back has words', () => {
  const server = readFileSync(new URL('../../crates/hub-server/src/api/sso.rs', import.meta.url), 'utf8');
  const codes = [...server.matchAll(/=> "error=([a-z-]+)"/g)].map((match) => match[1] ?? '');

  assert.equal(codes.length, 4);
  assert.deepEqual(codes.filter((code) => returnError(code) === null), []);
  assert.deepEqual([...server.matchAll(/=> "sso=([a-z-]+)"/g)].map((match) => match[1]), ['tested', 'problem']);
});

test('the question before a provider goes names all that ends with it, and what stays', () => {
  const html = render(h(WhatEnds, { issuer: 'https://login.acme.example' }));

  for (const words of ['https://login.acme.example', 'sign-ins', 'API tokens', 'desktop apps', 'connected apps', 'runner credentials', 'scheduled tasks', 'switched off', 'queued agent runs and test jobs', 'The domains stay']) {
    assert.ok(html.includes(words), words);
  }
});

test('a domain shows its record until it is proven, and only the administrator may vouch for it', () => {
  const waiting = domains(false, null);
  assert.match(waiting, /team-hub-verification=abc/);
  assert.match(waiting, /Check the record/);
  assert.doesNotMatch(waiting, /Vouch/);
  assert.match(domains(true, null), /Vouch/);

  const proven = domains(true, '2026-01-01T00:00:00.000Z');
  assert.match(proven, />proven</);
  assert.doesNotMatch(proven, /team-hub-verification|Check the record|Vouch/);
});

test('every phrase of the page has Polish', () => {
  const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1] ?? '');

  assert.ok(phrases.length > 50);
  assert.deepEqual([...phrases, 'Single sign-on'].filter((phrase) => !(phrase in pl)), []);
});
