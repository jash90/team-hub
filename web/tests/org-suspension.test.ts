// An organization the instance's administrator suspended (TEAM-178): the notice its people see
// (`src/components/org-deletion.tsx`) and the administrator's Organizations tab
// (`src/views/settings-instance.tsx`), in both languages.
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

const { OrgFrozenNotice } = await import('../src/components/org-deletion.tsx');
const { OrganizationRow, WhatRestoringDoes } = await import('../src/views/settings-instance.tsx');
const { SessionProvider } = await import('../src/session.tsx');
const { setLanguage } = await import('../src/i18n/index.ts');
const { pl } = await import('../src/i18n/pl.ts');

const suspension = { suspendedAt: '2026-12-22T10:00:00.000Z', reason: 'Invitations <b>sent</b> to strangers' };
const deletion = { requestedAt: '2026-12-20T10:00:00.000Z', requestedBy: 'Olga Other', deleteAfter: '2026-12-27T10:00:00.000Z' };

function notice(orgRole: 'owner' | 'member', org: object, language: 'en' | 'pl' = 'en'): string {
  const user = { id: 7, name: 'Olga Other', orgRole };
  const boot = { user, users: [user], org: { id: 2, name: 'Other company', ...org }, orgs: [], modules: [] } as never;
  setLanguage(language);
  const html = render(h(SessionProvider, { boot, refresh: async () => undefined }, h(OrgFrozenNotice)));
  setLanguage('en');

  // Dates and short words keep to their line with no-break spaces.
  return html.replaceAll('\u00a0', ' ');
}

const row = (extra: object = {}) =>
  render(
    h(OrganizationRow, {
      organization: { id: 2, name: 'Other company', createdAt: '2026-12-01T10:00:00.000Z', people: 3, owners: [{ id: 7, name: 'Olga Other', email: 'olga@other.example' }], usedBytes: 1536, ...extra } as never,
      onAsk: () => undefined,
    }),
  ).replaceAll('\u00a0', ' ');

test('an owner no mail goes to is marked, and the others are not', () => {
  const owners = [
    { id: 7, name: 'Olga Other', email: 'olga@other.example', mailStopped: true },
    { id: 8, name: 'Otto Owner', email: 'otto@other.example', mailStopped: false },
  ];
  assert.match(row({ owners }), /olga@other\.example<\/a><br\/?><span class="muted">No mail goes to this address/);
  assert.equal(row({ owners }).split('No mail goes').length, 2);
});

test('an organization that works shows no notice', () => {
  assert.equal(notice('owner', {}), '');
});

test('everybody reads that the organization is suspended, since when and why; only its owners what they can still do', () => {
  const member = notice('member', { suspension });
  assert.match(member, /The administrator of this instance suspended this organization on 22 Dec 2026\. Its data can only be read; each person can still change their own account and leave/);
  // The reason is somebody's text: never markup.
  assert.match(member, /Reason: Invitations &lt;b&gt;sent&lt;\/b&gt; to strangers/);
  assert.doesNotMatch(member, /Download its data/);
  assert.match(notice('owner', { suspension }), /<a href="\/settings\/organization"[^>]*>Download its data or delete it<\/a>/);

  const polish = notice('owner', { suspension }, 'pl');
  assert.match(polish, /Administrator tej instancji zawiesił tę organizację 22 gru 2026\. Jej dane można tylko przeglądać/);
  assert.match(polish, />Pobierz jej dane albo ją usuń<\/a>/);
  assert.match(polish, /Powód: Invitations/);
});

test('a suspension and a pending deletion both show, and an owner can still keep the organization', () => {
  const both = notice('owner', { suspension, deletion });
  assert.match(both, /suspended this organization/);
  assert.match(both, /will be deleted with everything in it/);
  assert.match(both, />Keep the organization<\/button>/);
  // The deletion is asked for already, and an organization to be deleted makes no archive.
  assert.doesNotMatch(both, /Download its data/);
  assert.doesNotMatch(notice('owner', { deletion }), /suspended/);
});

test('a row names the owners and their addresses, counts the people, and offers to suspend or to restore', () => {
  const working = row();
  assert.match(working, /Olga Other <a href="mailto:olga@other\.example">olga@other\.example<\/a>/);
  assert.match(working, /founded 1 Dec 2026 · 3 people · 1\.5 KB/);
  assert.match(working, />Suspend<\/button>/);
  assert.match(row({ people: 1 }), /· 1 person ·/);

  const suspended = row({ suspension, deleteAfter: deletion.deleteAfter });
  assert.match(suspended, /Suspended since 22 Dec 2026/);
  assert.match(suspended, /Reason: Invitations &lt;b&gt;/);
  assert.match(suspended, /Deleted after/);
  assert.match(suspended, />Restore<\/button>/);
});

test('restoring promises that everything goes on only where the organization is not to be deleted too', () => {
  const restoring = (extra: object, language: 'en' | 'pl' = 'en') => {
    setLanguage(language);
    const html = render(h(WhatRestoringDoes, extra as never));
    setLanguage('en');

    return html.replaceAll('\u00a0', ' ');
  };

  assert.match(restoring({}), /^<p>Its people change its data again/);
  assert.match(restoring({}, 'pl'), /^<p>Jej członkowie znów mogą zmieniać jej dane/);

  const { deleteAfter } = deletion;
  const pending = restoring({ deleteAfter });
  assert.match(pending, /its data can still only be read, and after 27 Dec/);
  assert.doesNotMatch(pending, /change its data again|go on by themselves/);
  const polish = restoring({ deleteAfter }, 'pl');
  assert.match(polish, /jej dane nadal będzie można tylko przeglądać, a po 27 gru/);
  assert.doesNotMatch(polish, /znów mogą zmieniać|ruszą same/);
});

test('the first organization of the instance is not offered to be suspended', () => {
  assert.doesNotMatch(row({ id: 1 }), /<button/);
});

test('every phrase of the tab has Polish, and it says what suspending an organization does not stop', () => {
  const source = readFileSync(new URL('../src/views/settings-instance.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);

  assert.ok(phrases.length >= 20, `${phrases.length}`);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), []);

  const honest = phrases.find((phrase) => phrase.startsWith('A founder can delete a suspended organization'));
  assert.ok(honest, 'what a suspension does not stop');
  assert.match(honest, /suspending their account too, under Accounts below/);
});
