// The Confluence connection card (`modules/confluence/web/index.tsx`, TEAM-56).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

// The page pulls in the shared controls, which listen to the browser when they load: give the bare
// window of `render.ts` what they reach for. React is imported only now, once `render.ts` takes
// this folder's packages from `web/`.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { Connection } = await import('../../web/index.tsx');
const { polish } = await import('../../web/pl.ts');

type Settings = Parameters<typeof Connection>[0]['settings'];

// Connected to Atlassian for Jira, with the e-mail and API token of Confluence Cloud still stored.
const connected: Settings = {
  baseUrl: 'https://acme.atlassian.net/wiki',
  email: 'anna@example.com',
  tokenHint: '…1234',
  configured: true,
  source: 'atlassian',
  atlassianState: 'connected',
  siteUrl: 'https://acme.atlassian.net',
  missingScopes: [],
};

const card = (settings: Settings) => render(h(Connection, { settings, onSaved: () => undefined }));
const section = (html: string) => /<details class="confluence-details">([\s\S]*?)<\/details>/.exec(html)?.[1] ?? '';

test('connected to Atlassian, Confluence Server or Data Center can still be set up: an address and a personal access token, no e-mail', () => {
  const html = card(connected);
  const server = section(html);

  assert.match(html, /Confluence Cloud goes through the organization&#x27;s Atlassian connection, to https:\/\/acme\.atlassian\.net/);
  assert.match(server, /<summary>Use Confluence Server or Data Center instead<\/summary>/);
  assert.match(server, /Confluence address<\/span><input class="input input-mono" placeholder="https:\/\/confluence\.example\.com" value=""\/>/);
  assert.match(server, /Personal access token<\/span><input class="input input-mono" type="password"/);
  // The stored Cloud address and e-mail are not offered: saved with them, Confluence would stay on Atlassian.
  assert.doesNotMatch(server, /type="email"|anna@example\.com|acme\.atlassian\.net/);
  assert.match(server, /<button[^>]*type="submit"[^>]*disabled=""/);
});

test('a broken connection, or one waiting for its site, offers Server and Data Center too', () => {
  for (const atlassianState of ['broken', 'choosing'] as const) {
    assert.match(section(card({ ...connected, atlassianState })), /Use Confluence Server or Data Center instead/, atlassianState);
  }
});

test('with an address and a token of its own, the card is the one form, without the Server and Data Center section', () => {
  const html = card({ ...connected, source: 'server', email: '', baseUrl: 'https://confluence.example.com', atlassianState: null, siteUrl: null });

  assert.equal(section(html), '');
  assert.match(html, /value="https:\/\/confluence\.example\.com"/);
});

test('the Server and Data Center section has Polish', () => {
  const phrases = [
    'Use Confluence Server or Data Center instead',
    'Once an address and a personal access token are saved, Confluence is reached there, not through the Atlassian connection.',
    'The address people open, with its context path.',
    'Personal access token',
  ];

  assert.deepEqual(
    phrases.filter((phrase) => !(phrase in polish)),
    [],
  );
});
