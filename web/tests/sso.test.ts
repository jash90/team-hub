// Signing in through one's organization (`src/views/sso.tsx`, TEAM-220).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

const kept = new Map<string, string>();
const browser = (globalThis as unknown as { window: { location: Record<string, string> } }).window;

// The router listens to the browser when it loads.
Object.assign(browser, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  scrollTo: () => undefined,
  scrollY: 0,
  history: { state: null, pushState: () => undefined, replaceState: () => undefined },
  sessionStorage: { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => kept.set(key, value), removeItem: (key: string) => kept.delete(key) },
});

const { FinishForm, signInError, toCompanySignIn, wantedPage } = await import('../src/views/sso.tsx');
const { LoginView } = await import('../src/views/auth.tsx');
const { setLegal } = await import('../src/legal.ts');
const { pl } = await import('../src/i18n/pl.ts');

const server = (path: string) => readFileSync(new URL(`../../crates/${path}`, import.meta.url), 'utf8');

test('the sign-in page offers it only where some organization has it', () => {
  const page = (onCompany?: () => void) => render(h(LoginView, { onDone: async () => undefined, onCompany }));

  assert.match(page(() => undefined), /<button[^>]*>Sign in with your company<\/button>/);
  assert.doesNotMatch(page(), /company/);
});

test('every code the server sends back has words, and the address chooses none', () => {
  const codes = [...(server('hub-app/src/services/sso/sign_in.rs').split('pub fn code(')[1]?.split('\n    }\n}')[0] ?? '').matchAll(/=> "([a-z-]+)"/g)].map((match) => match[1] ?? '');

  assert.equal(codes.length, 6);
  assert.deepEqual([...codes, 'busy', 'failed'].filter((code) => signInError(code) === null), []);
  assert.equal(signInError('Sign in at https://evil.example'), null);
  assert.equal(signInError(null), null);
  // Whoever is turned away reads the ways in that are left, and not whether the address has an account.
  assert.match(signInError('refused') ?? '', /open the link in the invitation.*sign in with it and connect your company account in Settings → Profile/);
});

test('whoever joins reads where to and as whom, and accepts the terms only when they are asked to', () => {
  const page = (asksTerms: boolean) => render(h(FinishForm, { offer: { organization: 'Acme', email: 'ada@acme.example', asksTerms } }));
  setLegal({ terms: 'terms', privacy: null, contact: null } as never);

  assert.match(page(true), /Join Acme[^]*ada@acme\.example[^]*<input type="checkbox" required=""/);
  assert.match(page(false), /Join Acme[^]*ada@acme\.example/);
  assert.doesNotMatch(page(false), /type="checkbox"/);
});

test('the page somebody wanted waits for them once, and is a page of this site', () => {
  const from = (pathname: string, search = '') => {
    Object.assign(browser.location, { origin: 'https://hub.example', pathname, search });
    toCompanySignIn();

    return [wantedPage(), wantedPage()];
  };

  assert.deepEqual(from('/issue/WEB-1', '?org=2'), ['/issue/WEB-1?org=2', null]);
  assert.deepEqual(from('/'), ['/', null]);
  assert.deepEqual(from('//evil.example/x'), ['/', null]);
  // Signed in, nobody has anything to do on the pages for signing in, nor on a page they wanted before those.
  Object.assign(browser.location, { pathname: '/issue/WEB-1', search: '' });
  toCompanySignIn();
  assert.deepEqual(from('/login'), [null, null]);
});

test('every phrase of these pages has Polish', () => {
  const source = readFileSync(new URL('../src/views/sso.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1] ?? '');

  assert.ok(phrases.length > 15);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), []);
});
