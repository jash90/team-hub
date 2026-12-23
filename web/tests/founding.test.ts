// Founding an organization from inside another one (`src/views/settings-founding.tsx`, TEAM-186):
// the administrator's card on the Organizations tab and a member's on the profile, in both languages.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h, type FunctionComponent } from 'react';

import { render } from './render.ts';

// The router listens to the browser when it loads; choosing a language reloads the page.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/', search: '', hash: '', reload: () => undefined },
});

const { FoundForOthersCard, FoundOwnCard } = await import('../src/views/settings-founding.tsx');
const { ConfirmAddressNote } = await import('../src/views/auth.tsx');
const { SessionProvider } = await import('../src/session.tsx');
const { setLanguage } = await import('../src/i18n/index.ts');
const { pl } = await import('../src/i18n/pl.ts');

function shown(card: FunctionComponent, language: 'en' | 'pl' = 'en'): string {
  const boot = { user: { id: 7, email: 'olga@other.example' }, users: [], modules: [], newOrgQuotaBytes: 1.25 * 1024 ** 3 } as never;
  setLanguage(language);
  const html = render(h(SessionProvider, { boot, refresh: async () => undefined }, h(card)));
  setLanguage('en');

  // Sizes and short words keep to their line with no-break spaces.
  return html.replaceAll('\u00a0', ' ');
}

test('the administrator reads the three steps and what the organization starts with', () => {
  const html = shown(FoundForOthersCard);
  assert.match(html, /You found it and become its owner\. Then invite the person who will run it, as an owner, and once they are in, leave it in your profile\./);
  assert.match(html, /default limits of this instance and 1\.25 GB of room for files/);
  assert.match(html, /also while registration is closed/);
  assert.match(html, /aria-label="Organization name"/);
  assert.match(shown(FoundForOthersCard, 'pl'), /Potem zaproś jako właściciela osobę, która ją poprowadzi, a gdy dołączy, opuść organizację/);
});

test('a member reads that they own it, how much room it has, and that an account founds one', () => {
  const html = shown(FoundOwnCard);
  assert.match(html, /You become its owner\. It starts empty\. It has 1\.25 GB of room for files\. An account founds one;/);
  assert.doesNotMatch(html, /registration|limits of this instance/);
  assert.match(shown(FoundOwnCard, 'pl'), /Jedno konto zakłada jedną/);
});

test('an address to confirm first is asked for in the words of what was refused', () => {
  assert.match(render(h(ConfirmAddressNote, { email: 'olga@other.example', founding: true })), /before you found an organization/);
  assert.match(render(h(ConfirmAddressNote, { email: 'olga@other.example' })), /before you ask to join/);
});

test('every phrase of the cards has Polish', () => {
  const source = readFileSync(new URL('../src/views/settings-founding.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);

  assert.ok(phrases.length >= 8, `${phrases.length}`);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), []);
});
