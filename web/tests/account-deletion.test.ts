// Deleting one's own account (`src/components/delete-account.tsx`, TEAM-184), or that of somebody who
// cannot sign in (`src/views/settings-instance.tsx`): what the dialog says of each organization before the
// password is asked for, that it asks for none while something refuses the deletion, and how a deleted
// account is named afterwards, in both languages.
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

const { AccountDeletionPlan, DeleteAccountFields } = await import('../src/components/delete-account.tsx');
const { nameShown, personName } = await import('../src/components/ui.tsx');
const { AccountRow } = await import('../src/views/settings-instance.tsx');
const { setLanguage } = await import('../src/i18n/index.ts');
const { pl } = await import('../src/i18n/pl.ts');

type Plan = Parameters<typeof AccountDeletionPlan>[0]['plan'];

const organization = (id: number, outcome: Plan['organizations'][number]['outcome'], extra: object = {}) => ({ id, name: `Company ${id}`, outcome, endsAtlassian: false, ...extra });
const plan = (organizations: Plan['organizations'], lastOperator = false, endsAtlassianElsewhere = false): Plan => ({ organizations, lastOperator, endsAtlassianElsewhere });
const REASON = 'Other people are in this organization: make one of them its owner first, or delete the organization';

function shown(element: Parameters<typeof render>[0], language: 'en' | 'pl' = 'en'): string {
  setLanguage(language);
  const html = render(element);
  setLanguage('en');

  return html.replaceAll('\u00a0', ' ').replaceAll('&#x27;', "'");
}

const fields = (shownPlan: Plan, language: 'en' | 'pl' = 'en') =>
  shown(h(DeleteAccountFields, { plan: shownPlan, onOpen: () => undefined, agreed: false, onAgree: () => undefined, password: '', onPassword: () => undefined }), language);

test('each organization says what happens to it, and the one that goes says it before the password is asked for', () => {
  const html = fields(plan([organization(2, 'leaves'), organization(3, 'deleted')]));
  assert.match(html, /<strong>Company 2<\/strong><br\/>It stays, with the issues, comments and files written there/);
  assert.match(html, /<strong>Company 3<\/strong><br\/>It is deleted together with the account, since nobody else can sign in to it\. Access to it ends now and nobody can take that back\. Its data goes for good after 7 days, and within 30 more days from the copies of the database the server makes by itself\. Backup copies kept by the instance’s operator may last longer\./);
  assert.ok(html.indexOf('nobody can take that back') < html.indexOf('type="password"'), html);
  assert.match(html, /type="checkbox"[^>]*\/><span>Delete with my account, for good: Company 3<\/span>/);
  assert.match(html, /Your name and e-mail address stay for a time in copies: in the audit logs of your organizations for up to a year/);
  assert.match(html, /What stays for good: the names of your runners, often the name of a computer/);

  const polish = fields(plan([organization(3, 'deleted')]), 'pl');
  assert.match(polish, /Zostanie usunięta razem z kontem, bo nikt inny nie może się do niej zalogować\. Dostęp do niej kończy się teraz i nikt nie może tego cofnąć/);
  assert.match(polish, /Usuń razem z moim kontem, na dobre: Company 3/);
});

test('without an organization that goes there is nothing to agree to, only the password', () => {
  for (const each of [plan([]), plan([organization(2, 'leaves')])]) {
    const html = fields(each);
    assert.doesNotMatch(html, /type="checkbox"/);
    assert.match(html, /type="password"/);
  }

  assert.match(fields(plan([organization(2, 'leaves', { endsAtlassian: true })])), /It reaches Jira and Confluence with this account’s access to Atlassian: that stops until an owner connects it again/);

  // One they have left is not listed, and stops all the same.
  assert.doesNotMatch(fields(plan([])), /not shown here/);
  assert.match(fields(plan([], false, true)), /An organization that is not shown here reaches Jira or Confluence with this account’s access to Atlassian: that stops until one of its owners connects it again/);
  assert.match(fields(plan([], false, true), 'pl'), /Organizacja, której tu nie widać, łączy się z Jirą lub Confluence, korzystając z dostępu tego konta do Atlassiana/);
});

test('an organization that is to be deleted already is not said to stay', () => {
  const html = fields(plan([organization(2, 'leaves', { deleteAfter: '2026-12-29T10:00:00.000Z' })]));
  assert.match(html, /It is to be deleted after .* already\. Without this account, only another of its owners can take that back/);
  assert.doesNotMatch(html, /It stays/);
});

test('while something refuses the deletion the dialog says what to do first and asks for no password', () => {
  const refused = fields(plan([organization(2, 'refused', { reason: REASON }), organization(3, 'deleted')]));
  assert.match(refused, /cannot be deleted yet\. Settle this first/);
  assert.ok(refused.includes(REASON), refused);
  assert.equal(refused.match(/>Open its settings<\/button>/g)?.length, 1, 'of the one that needs it');
  assert.doesNotMatch(refused, /type="(password|checkbox)"/);

  const last = fields(plan([organization(2, 'leaves')], true));
  assert.match(last, /last administrator of this instance who can sign in\. Make somebody else one first/);
  assert.doesNotMatch(last, /type="password"/);

  // What the server says comes in the reader's language.
  assert.match(fields(plan([organization(2, 'refused', { reason: REASON })]), 'pl'), /W tej organizacji są inne osoby: najpierw uczyń którąś z nich właścicielem albo usuń organizację/);
  const busy = 'A Jira import of this organization is running; wait until it is done or cancel it';
  assert.match(fields(plan([organization(2, 'refused', { reason: busy })]), 'pl'), /Trwa import z Jiry/);
});

test('every phrase of deleting an account has Polish', () => {
  for (const file of ['components/delete-account.tsx', 'views/settings-instance.tsx']) {
    const source = readFileSync(new URL(`../src/${file}`, import.meta.url), 'utf8');
    const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);
    assert.ok(phrases.length > 10, `${file}: ${phrases.length}`);
    assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), [], file);
  }
});

test('a deleted account is named in the language of the interface, and not as somebody who left', () => {
  const person = { id: 7, name: 'Deleted account', email: '', role: 'member', active: false, color: '#fff', githubLogin: null, former: true, deleted: true } as const;
  assert.equal(personName(person), 'Deleted account');
  assert.equal(personName({ ...person, name: 'Mia Member', deleted: undefined }), 'Mia Member (former member)');
  assert.equal(nameShown('Mia Member'), 'Mia Member');
  setLanguage('pl');
  assert.equal(nameShown('Deleted account'), 'Usunięte konto');
  setLanguage('en');
});

test('the administrator is offered to delete only an account nobody can sign in to', () => {
  const account = { id: 7, email: 'mia@other.example', createdAt: '2026-12-01T10:00:00.000Z', organizations: 1, owned: [], operator: false, terms: [] };
  const row = (extra: object, language: 'en' | 'pl' = 'en') => shown(h(AccountRow, { account: { ...account, ...extra } as never, onAsk: () => undefined, onDelete: () => undefined }), language);
  assert.doesNotMatch(row({}), />Delete</);
  assert.match(row({ deletion: plan([]) }), />Suspend<\/button>.*>Delete<\/button>/);
  const suspension = { suspendedAt: '2026-12-22T10:00:00.000Z', reason: 'An account with this address was deleted while it was suspended' };
  assert.match(row({ suspension, deletion: plan([]) }, 'pl'), /Powód: Konto z tym adresem zostało usunięte, gdy było zawieszone.*>Przywróć<\/button>.*>Usuń<\/button>/);
});
