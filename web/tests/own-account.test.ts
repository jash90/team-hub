// One's own account while every organization of somebody lets its members in only with a company account
// (`src/views/own-account.tsx` in the lobby, TEAM-220).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { LobbyView } = await import('../src/views/lobby.tsx');
const { pl } = await import('../src/i18n/pl.ts');

type Lobby = Parameters<typeof LobbyView>[0]['lobby'];

const acme = { id: 2, name: 'Acme' };
const user = { id: 7, name: 'Ona Own', email: 'ona@acme.example' } as Lobby['user'];
const newcomer: Lobby = { user, needsConfirmation: false, pendingJoin: false, canFound: true, joinRequests: [], declinedRequests: [], companyOnly: [], invitations: [] };
const own: Lobby = { ...newcomer, companyOnly: [acme] };
const page = (lobby: Lobby) => render(h(LobbyView, { lobby, onChange: async () => undefined, onCompany: () => undefined }));

test('it says whose page it is, names the organization that is not in it, and leads to the company', () => {
  const html = page(own);

  assert.match(html, /Your account/);
  assert.match(html, /nothing of Acme is in it: members get in there only with a company account/);
  assert.match(html, /Sign in with your company<\/button>/);
  assert.doesNotMatch(html, /does not belong to any organization|Open Acme/);
});

test('it has the account itself and the ways into other organizations', () => {
  const html = page(own);

  for (const words of ['value="Ona Own"', 'value="ona@acme.example"', 'Change password', 'Delete account', 'Found an organization', 'Ask to join', 'Sign out']) {
    assert.ok(html.includes(words), words);
  }
  // The password is asked for once the address is another one.
  assert.doesNotMatch(html, /Needed to change the address/);
  assert.match(page({ ...own, joinRequests: [{ id: 1, organization: 'Beta', createdAt: '2026-01-01' }] }), /Your account[^]*Beta[^]*Withdraw/);
});

test('an invitation is answered there', () => {
  const invitation = { orgId: 3, organization: 'Beta', invitedBy: 'Bea', sentAt: '2026-01-01T00:00:00.000Z', expiresAt: '2026-02-01T00:00:00.000Z' };

  assert.match(page({ ...own, invitations: [invitation] }), /Beta[^]*from Bea[^]*Accept<\/button>[^]*Decline<\/button>/);
  assert.doesNotMatch(page(own), /Accept<\/button>/);
});

test('an organization a password opens again is one click away', () => {
  const html = page({ ...newcomer, opens: acme });

  assert.match(html, /Open Acme<\/button>/);
  assert.match(html, /Your account/);
  assert.doesNotMatch(html, /Sign in with your company|does not belong to any organization/);
});

test('an account in no organization yet sees what it always did', () => {
  const html = page(newcomer);

  assert.match(html, /Welcome, Ona Own[^]*does not belong to any organization yet/);
  assert.doesNotMatch(html, /Sign in with your company|Change password|Your account<|Open /);
});

test('every phrase of it has Polish', () => {
  const source = readFileSync(new URL('../src/views/own-account.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1] ?? '');

  assert.ok(phrases.length > 15);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), []);
});
