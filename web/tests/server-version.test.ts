// The version of the server under Settings, and the changelog it opens (TEAM-183,
// `src/components/server-version.tsx`), in both languages.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The router listens to the browser when it loads; choosing a language reloads the page.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/', search: '', reload: () => undefined },
});

const { ServerVersion } = await import('../src/components/server-version.tsx');
const { SessionProvider } = await import('../src/session.tsx');
const { setLanguage } = await import('../src/i18n/index.ts');

function shown(language: 'en' | 'pl', role = 'member'): string {
  const boot = { version: '1.2.3', user: { id: 7, role }, users: [], modules: [] } as never;
  setLanguage(language);
  const html = render(h(SessionProvider, { boot, refresh: async () => undefined }, h(ServerVersion)));
  setLanguage('en');

  return html;
}

test('Settings say which version the server runs, and lead to its changelog', () => {
  assert.match(shown('en'), /TeamHub 1\.2\.3<.*<button[^>]*>Changelog<\/button>/);
  assert.match(shown('pl'), /TeamHub 1\.2\.3<.*<button[^>]*>Co nowego<\/button>/);
});

test('only the administrator of the instance can ask everybody to reload', () => {
  assert.doesNotMatch(shown('en'), /Ask everybody/);
  assert.match(shown('en', 'admin'), /<button[^>]*>Ask everybody to reload<\/button>/);
  assert.match(shown('pl', 'admin'), /Poproś wszystkich/);
});

test('every link of the changelog is a whole address: it is read inside the application, not beside the repository’s files', () => {
  const links = [...readFileSync(new URL('../../CHANGELOG.md', import.meta.url), 'utf8').matchAll(/\]\(([^)]*)\)/g)].map((found) => found[1]);

  assert.ok(links.length > 0);
  assert.deepEqual(
    links.filter((link) => !link.startsWith('https://')),
    [],
  );
});
