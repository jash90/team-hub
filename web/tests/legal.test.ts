// The terms, the privacy policy and the contact of whoever runs the instance (TEAM-169): what the
// signed-out screens show of them (`src/legal.ts`, `src/components/legal.tsx`), and where the links lead.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The views pull in the shared controls and the router, which listen to the browser when they load.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { hash: '', pathname: '/register', search: '' },
});

const { contactAddress, setLegal, textAddress } = await import('../src/legal.ts');
const { LegalLinks } = await import('../src/components/legal.tsx');
const { LoginView, RegisterView } = await import('../src/views/auth.tsx');
const { pl } = await import('../src/i18n/pl.ts');

const nothing = async () => undefined;
const all = { terms: true, privacy: true, contact: 'kontakt@hub.example' };
const login = () => render(h(LoginView, { onDone: nothing }));
/** The form of the sign-up page, as a link to join opens it. */
const register = () => render(h(RegisterView, { open: true, code: 'a1b2c3', onDone: nothing }));

afterEach(() => setLegal(undefined));

test('a text is in the language of the interface, and the contact is a page or an address to write to', () => {
  assert.equal(textAddress('terms', 'en'), '/terms');
  assert.equal(textAddress('terms', 'pl'), '/pl/terms');
  assert.equal(textAddress('privacy', 'pl'), '/pl/privacy');
  assert.equal(contactAddress('kontakt@hub.example'), 'mailto:kontakt@hub.example');
  assert.equal(contactAddress('https://hub.example/contact'), 'https://hub.example/contact');
});

test('without anything set the screens show no link and no checkbox', () => {
  for (const html of [login(), register()]) {
    assert.doesNotMatch(html, /legal-links|\/terms|\/privacy|mailto:|type="checkbox"/);
  }
});

test('the signed-out screens link to what is set, and only to that', () => {
  setLegal(all);
  const html = login();

  assert.match(html, /<a href="\/terms" target="_blank" rel="noreferrer">Terms<\/a>/);
  assert.match(html, /<a href="\/privacy" target="_blank" rel="noreferrer">Privacy policy<\/a>/);
  assert.match(html, /<a href="mailto:kontakt@hub\.example" title="kontakt@hub\.example">Contact<\/a>/);
  assert.doesNotMatch(html, /type="checkbox"/, 'signing in accepts nothing');

  setLegal({ terms: false, privacy: false, contact: 'https://hub.example/contact' });
  assert.equal(render(h(LegalLinks)), '<footer class="legal-links"><a href="https://hub.example/contact" title="https://hub.example/contact" target="_blank" rel="noreferrer">Contact</a></footer>');
});

test('making an account takes accepting the terms, while the privacy policy is a link alone', () => {
  setLegal(all);
  const html = register();

  assert.match(html, /<input type="checkbox" required=""\/><span>I accept the <a href="\/terms" target="_blank" rel="noreferrer">terms<\/a><\/span>/);
  assert.match(html, /How your data is handled: <a href="\/privacy" target="_blank" rel="noreferrer">Privacy policy<\/a>/);

  setLegal({ ...all, terms: false });
  assert.doesNotMatch(register(), /type="checkbox"/);
  assert.match(register(), /How your data is handled/);
});

test('the links and the contact beside the quota have their Polish', () => {
  assert.deepEqual([pl.Terms, pl['Privacy policy'], pl.Contact], ['Regulamin', 'Polityka prywatności', 'Kontakt']);

  const storage = readFileSync(new URL('../src/views/settings-storage.tsx', import.meta.url), 'utf8');
  assert.match(storage, /\{t\('Need more room\? Write to'\)\} <ContactLink contact=\{contact\}>/);
  assert.ok('Need more room? Write to' in pl);
});
