// What a shared runner signs in with, on the Runners page (TEAM-221): who sees it, what each may do with
// it, and what the page says before something is taken away (`src/views/runner-credentials.tsx`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The views pull in the shared controls and the router, which listen to the browser when they load.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { hash: '', pathname: '/runners', search: '', origin: 'https://hub.example' },
});

const { CredentialCard, RunnerCredentials } = await import('../src/views/runner-credentials.tsx');
const { RunnersView } = await import('../src/views/runners.tsx');
const { SessionProvider } = await import('../src/session.tsx');
const { auditSummary } = await import('../src/views/audit-log.ts');
const { pl } = await import('../src/i18n/pl.ts');

type Credential = Parameters<typeof CredentialCard>[0]['credential'];

const person = (role: string, orgRole: string) => ({ id: 7, name: 'Olga Owner', role, orgRole });
const as = (user: ReturnType<typeof person>, view: ReturnType<typeof h>) =>
  render(h(SessionProvider, { boot: { user, users: [user], modules: [] } as never, refresh: async () => undefined }, view));
const credential = (over: Partial<Credential> = {}): Credential => ({
  id: 3,
  name: 'Build server',
  hint: '…a1b2',
  agentRuns: false,
  userId: 7,
  works: true,
  createdAt: '2026-12-22T10:00:00.000Z',
  lastUsedAt: null,
  ...over,
});
const card = (over: Partial<Credential>, may: { owner: boolean; operator: boolean }) =>
  as(person('member', 'owner'), h(CredentialCard, { credential: credential(over), ...may, onChanged: () => undefined }));

test('an owner and the instance’s administrator see the credentials on the Runners page, a member does not', () => {
  assert.match(as(person('member', 'owner'), h(RunnersView)), /Runner credentials/);
  assert.match(as(person('admin', 'member'), h(RunnersView)), /Runner credentials/);
  assert.doesNotMatch(as(person('member', 'member'), h(RunnersView)), /credential/);
});

test('the page says that no runner can use one yet, before the form that makes one', () => {
  const html = as(person('member', 'owner'), h(RunnerCredentials));

  assert.match(html, /No runner can use one yet: that takes a newer version of the runner than today’s/);
  assert.ok(html.indexOf('No runner can use one yet') < html.indexOf('<form'));
});

test('only an owner makes one, and only the administrator lets it take agent runs', () => {
  const owner = as(person('member', 'owner'), h(RunnerCredentials));
  const both = as(person('admin', 'owner'), h(RunnerCredentials));

  assert.match(owner, /<form/);
  assert.doesNotMatch(owner, /type="checkbox"/);
  assert.match(owner, /The administrator of this instance can let it take agent runs too/);
  assert.match(both, /type="checkbox"/);
  assert.match(both, /people’s own keys reach this runner/);
  assert.doesNotMatch(as(person('admin', 'member'), h(RunnerCredentials)), /<form/);
});

test('a credential shows what it may do, who made it and when it was last used', () => {
  const fresh = card({}, { owner: true, operator: false });

  for (const shown of ['Build server', '…a1b2', 'test jobs only', 'made by Olga Owner', 'never used']) {
    assert.ok(fresh.includes(shown), shown);
  }

  assert.doesNotMatch(fresh, /does not work now/);
  const other = card({ agentRuns: true, works: false, lastUsedAt: '2026-12-22T10:00:00.000Z' }, { owner: true, operator: false });
  assert.match(other, /test jobs and agent runs/);
  assert.match(other, /does not work now/);
  assert.match(other, /last used/);
});

test('an owner revokes, the administrator decides about agent runs, and each has a name for a screen reader', () => {
  const owner = card({}, { owner: true, operator: false });
  const operator = card({}, { owner: false, operator: true });

  assert.match(owner, /aria-label="Revoke “Build server”"/);
  assert.doesNotMatch(owner, /agent runs</);
  assert.match(operator, /Allow agent runs</);
  assert.doesNotMatch(operator, /Revoke/);
  assert.match(card({ agentRuns: true }, { owner: false, operator: true }), /Take agent runs away</);
});

test('every phrase of it has its Polish', () => {
  const source = readFileSync(new URL('../src/views/runner-credentials.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\('([^']+)'/g)].map((match) => match[1]);

  assert.ok(phrases.length > 25);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), []);
});

test('the audit log names the credential that was made, changed or revoked', () => {
  const entry = { id: 1, at: '2026-12-22T10:00:00.000Z', actorId: 7, actorName: 'Olga Owner', actorLabel: null, targetType: 'runner_credential', targetId: 3, targetLabel: 'Build server', project: null, detail: {} };

  assert.equal(auditSummary({ ...entry, kind: 'runner_credential.created' }), 'Created a runner’s credential: Build server');
  assert.equal(auditSummary({ ...entry, kind: 'runner_credential.revoked' }), 'Revoked a runner’s credential: Build server');
});
