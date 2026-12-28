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

const { CompanyOnlyView, FinishForm, signInError, toCompanySignIn, wantedPage } = await import('../src/views/sso.tsx');
const { api, onCompanyAsked } = await import('../src/api.ts');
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

  assert.equal(codes.length, 7);
  assert.deepEqual([...codes, 'busy', 'failed'].filter((code) => signInError(code) === null), []);
  assert.equal(signInError('Sign in at https://evil.example'), null);
  assert.equal(signInError(null), null);
  // Whoever is turned away reads the ways in that are left, and not whether the address has an account.
  assert.match(signInError('refused') ?? '', /open the link in the invitation.*sign in with it: you are then led to your company’s page, or you connect your company account in Settings → Profile/);
});

test('whoever joins reads where to and as whom, and accepts the terms only when they are asked to', () => {
  const page = (asksTerms: boolean) => render(h(FinishForm, { offer: { organization: 'Acme', email: 'ada@acme.example', asksTerms } }));
  setLegal({ terms: 'terms', privacy: null, contact: null } as never);

  assert.match(page(true), /Join Acme[^]*ada@acme\.example[^]*<input type="checkbox" required=""/);
  assert.match(page(false), /Join Acme[^]*ada@acme\.example/);
  assert.doesNotMatch(page(false), /type="checkbox"/);
});

test('a password that does not let its owner in leads to the company, wherever it was typed', async () => {
  const organizations = [{ id: 2, name: 'Acme' }];
  const about = { email: 'ada@acme.example', organizations };
  const heard: unknown[] = [];
  const fetched = globalThis.fetch;
  globalThis.fetch = async () => new Response(JSON.stringify({ error: { code: 'sso_required', message: 'Refused', about } }), { status: 403 });
  onCompanyAsked((asked) => heard.push(asked));

  try {
    await assert.rejects(api.post('/api/login', { email: 'Ada@acme.example', password: 'the password' }), { code: 'sso_required' });
    await assert.rejects(api.post('/api/session/org', { orgId: 2 }), { code: 'sso_required' });
  } finally {
    globalThis.fetch = fetched;
    onCompanyAsked(null);
  }

  assert.deepEqual(heard, [{ ...about, password: 'the password' }, { ...about, password: '' }]);
});

test('the page in between says whose account is connected, and asks only for what is missing', () => {
  const page = (password: string, names: string[], signedIn: 'organization' | 'account' | null = null) =>
    render(h(CompanyOnlyView, { asked: { email: 'ada@acme.example', password, organizations: names.map((name, index) => ({ id: index + 2, name })) }, signedIn, onBack: () => undefined, onOwnAccount: async () => undefined }));
  const typed = page('the password', ['Acme']);

  assert.match(typed, /Acme lets its members in only with a company account[^]*connected to your TeamHub account ada@acme\.example/);
  assert.doesNotMatch(typed, /<input|<select|the password|this organization alone/);
  // Somebody signed in elsewhere has not typed it, and is told where they will be.
  const switching = page('', ['Acme'], 'organization');
  assert.match(switching, /<input[^>]*type="password"[^>]*required=""/);
  assert.match(switching, /You are then in this organization alone. To get back to your others/);
  assert.match(page('', ['Acme'], 'account'), /You are then in this organization alone. To get back to your own account/);
  // Their own account is the second choice of whoever has just typed the password, after the company's page.
  assert.match(typed, /Continue<\/button>[^]*Open only my own account<\/button>[^]*Nothing of the company is there/);
  assert.doesNotMatch(switching, /own account/);
  assert.match(page('the password', ['Acme', 'Beta']), /Open only my own account/);
  assert.match(page('the password', ['Acme', 'Beta']), /<select[^]*Acme[^]*Beta[^]*<\/select>/);
});

test('inside the desktop app both pages lead to the browser, where alone a company account signs in', () => {
  const pages = () => [
    render(h(LoginView, { onDone: async () => undefined, onCompany: () => undefined })),
    render(h(CompanyOnlyView, { asked: { email: 'ada@acme.example', password: 'the password', organizations: [{ id: 2, name: 'Acme' }] }, signedIn: null, onBack: () => undefined, onOwnAccount: async () => undefined })),
  ];
  const toBrowser = /<a href="\/login" target="_blank" rel="noreferrer">https:\/\/hub\.example<\/a>/;
  Object.assign(browser.location, { origin: 'https://hub.example' });
  pages().forEach((page) => assert.doesNotMatch(page, toBrowser));
  Object.assign(browser, { __TEAM_HUB_DESKTOP__: { runnerId: 'laptop' } });

  try {
    const [login = '', company = ''] = pages();

    assert.match(login, toBrowser);
    // A password signs in there as before.
    assert.match(login, /type="password"/);
    assert.doesNotMatch(login, /Sign in with your company/);
    assert.match(company, toBrowser);
    // The second choice is there too: a password is what this window takes.
    assert.match(company, /Only a company account lets you into Acme\.[^]*Open only my own account<\/button>[^]*Back/);
    assert.doesNotMatch(company, /Continue/);
  } finally {
    Reflect.deleteProperty(browser, '__TEAM_HUB_DESKTOP__');
  }
});

test('the page somebody wanted waits for them once, and is a page of this site', () => {
  const from = (pathname: string, search = '') => {
    Object.assign(browser.location, { origin: 'https://hub.example', pathname, search });
    toCompanySignIn();

    return [wantedPage(), wantedPage()];
  };

  assert.deepEqual(from('/issue/WEB-1', '?org=2'), ['/issue/WEB-1?org=2', null]);
  // The desktop app waits for a yes there.
  assert.deepEqual(from('/desktop/pair', '?code=ABCD2345'), ['/desktop/pair?code=ABCD2345', null]);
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
