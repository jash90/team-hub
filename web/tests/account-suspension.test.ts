// An account the instance's administrator suspends and restores (TEAM-181): the Accounts card of the
// Organizations tab (`src/views/settings-instance.tsx`), and what an owner sees on the People page
// (`src/views/settings-people.tsx`), in both languages.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The router listens to the browser when it loads; choosing a language reloads the page.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/', search: '', reload: () => undefined },
});

const { AccountRow, LeftWithoutOwner } = await import('../src/views/settings-instance.tsx');
const { SuspendedTag } = await import('../src/views/settings-people.tsx');
const { setLanguage } = await import('../src/i18n/index.ts');
const { setLegal } = await import('../src/legal.ts');

const suspension = { suspendedAt: '2026-12-22T10:00:00.000Z', reason: 'Invitations <b>sent</b> to strangers' };
const owned = [
  { id: 2, name: 'Other company', soleOwner: true },
  { id: 3, name: 'Second company', soleOwner: false },
];

function shown(element: Parameters<typeof render>[0], language: 'en' | 'pl' = 'en'): string {
  setLanguage(language);
  const html = render(element);
  setLanguage('en');

  // Dates and short words keep to their line with no-break spaces.
  return html.replaceAll('\u00a0', ' ');
}

const row = (extra: object = {}, language: 'en' | 'pl' = 'en') =>
  shown(
    h(AccountRow, {
      account: { id: 7, email: 'mia@other.example', createdAt: '2026-12-01T10:00:00.000Z', organizations: 1, owned: [], operator: false, terms: [], ...extra } as never,
      onAsk: () => undefined,
      onDelete: () => undefined,
    }),
    language,
  );

test('an account that owns nothing shows its address, since when it is and in how many organizations, and offers to suspend it', () => {
  const member = row({ organizations: 2 });
  assert.match(member, /<strong>mia@other\.example<\/strong>/);
  assert.match(member, /<span class="muted">account since 1 Dec 2026 · 2 organizations<\/span>/, 'no name before it');
  assert.doesNotMatch(member, /Owns/);
  assert.match(member, />Suspend<\/button>/);

  const polish = row({ organizations: 5 }, 'pl');
  assert.match(polish, /konto od 1 gru 2026 · 5 organizacji/);
  assert.match(polish, />Zawieś<\/button>/);
});

test('an owner is named with the organizations they own', () => {
  const owner = row({ name: 'Olga Other', owned });
  assert.match(owner, /Olga Other · account since/);
  assert.match(owner, /Owns: Other company, Second company/);
  assert.match(row({ name: 'Olga Other', owned }, 'pl'), /Właściciel organizacji: Other company, Second company/);
});

test('a suspended account says since when and why, and is offered to be restored', () => {
  const suspended = row({ suspension });
  assert.match(suspended, /Account suspended since 22 Dec 2026/);
  // The reason is somebody's text: never markup.
  assert.match(suspended, /Reason: Invitations &lt;b&gt;sent&lt;\/b&gt; to strangers/);
  assert.match(suspended, />Restore<\/button>/);
  assert.match(row({ suspension }, 'pl'), /Zawieszone od 22 gru 2026/);
});

test('an administrator of the instance is not offered to be suspended, and the row says why', () => {
  const operator = row({ operator: true });
  assert.doesNotMatch(operator, /<button/);
  assert.match(operator, /It administers this instance, so it cannot be suspended/);
  assert.match(row({ operator: true }, 'pl'), /To konto administruje tą instancją, więc nie można go zawiesić/);
});

test('an address no mail goes to says so, for the letter about a suspension does not reach it', () => {
  assert.match(row({ mailStopped: true }), /No mail goes to this address: it bounced or was reported as spam\. Tell this person about a suspension another way\./);
  assert.match(row({ mailStopped: true, suspension }, 'pl'), /Na ten adres nie idą maile, bo się odbiły albo ktoś zgłosił je jako spam\. O zawieszeniu powiadom tę osobę w inny sposób\./);
  assert.doesNotMatch(row({ mailStopped: false }), /No mail goes/);
});

test('the row says which terms the account accepted and when, with their text in both languages, or that there is no record', () => {
  const legal = { terms: true, privacy: false, contact: null };
  const [old, now] = ['ab12'.repeat(16), 'cd34'.repeat(16)];
  const terms = [
    { version: now, acceptedAt: '2026-12-23T10:00:00.000Z' },
    { version: old, acceptedAt: '2025-12-01T10:00:00.000Z' },
  ];

  setLegal(legal);
  const accepted = row({ terms });
  assert.match(accepted, /accepted the terms on 23 Dec 2026, version cd34cd34cd34.*accepted the terms on 1 Dec 2025, version ab12ab12ab12/);

  for (const version of [old, now]) {
    for (const language of ['en', 'pl']) {
      assert.match(accepted, new RegExp(`<a href="/api/admin/terms/${version}/${language}" target="_blank"`));
    }
  }

  assert.doesNotMatch(accepted, /no record/);
  assert.match(row({ terms }, 'pl'), /akceptacja regulaminu: 23 gru 2026, wersja cd34cd34cd34/);
  assert.match(row(), /no record of accepting the terms/);
  assert.match(row({}, 'pl'), /brak zapisu o akceptacji regulaminu/);

  // Without terms nobody is asked for them, so there is nothing to miss; what was accepted before stays.
  setLegal(undefined);
  assert.doesNotMatch(row(), /terms/);
  assert.match(row({ terms }), /accepted the terms on 23 Dec 2026/);
});

test('suspending names only the organizations nobody else who can sign in owns', () => {
  const left = shown(h(LeftWithoutOwner, { owned }));
  assert.match(left, /Organizations left without an owner who can sign in: Other company\. Their members keep working/);
  assert.doesNotMatch(left, /Second company/);
  assert.match(shown(h(LeftWithoutOwner, { owned }), 'pl'), /żaden właściciel mogący się zalogować: Other company\. Ich członkowie pracują dalej/);
  assert.equal(shown(h(LeftWithoutOwner, { owned: [owned[1]!] })), '');
});

test('an owner reads on the People page who suspended the account, and not why', () => {
  assert.match(shown(h(SuspendedTag)), />account suspended<\/span><span class="muted">by the administrator of this instance</);
  assert.match(shown(h(SuspendedTag), 'pl'), />konto zawieszone<\/span><span class="muted">przez administratora tej instancji</);
});
