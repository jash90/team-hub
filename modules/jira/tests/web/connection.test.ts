// How the Jira settings speak of the organization's Atlassian connection (`modules/jira/web/connection.ts`, TEAM-56).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { atlassianNote, freshnessPhrase, reconnectNote, webhookNote } from '../../web/connection.ts';
import { polish } from '../../web/pl.ts';

type Settings = Parameters<typeof atlassianNote>[0];

const base: Settings = {
  baseUrl: '',
  email: '',
  tokenHint: null,
  configured: true,
  source: 'atlassian',
  atlassianState: 'connected',
  siteUrl: 'https://acme.atlassian.net',
  missingScopes: [],
  webhook: {
    state: 'registered',
    error: null,
    projects: 2,
    leftOut: 0,
    expiresAt: '2027-01-07T12:00:00.000Z',
    registeredAt: '2026-12-08T12:00:00.000Z',
    registeredBy: 'Ada Admin',
    lastDeliveryAt: '2026-12-08T13:00:00.000Z',
    live: true,
  },
};

test('a working connection names the site Jira Cloud goes to, and says the token is not used', () => {
  const note = atlassianNote(base);

  assert.equal(note?.ok, true);
  assert.deepEqual(note?.values, { site: 'https://acme.atlassian.net' });
  assert.match(note?.phrase ?? '', /to \{site\}\. The address, e-mail and token are not used/);
});

test('a broken connection, or one waiting for its site, is a problem: nothing goes to Jira and the token does not stand in', () => {
  assert.equal(atlassianNote({ ...base, atlassianState: 'broken' })?.ok, false);
  assert.match(atlassianNote({ ...base, atlassianState: 'broken' })?.phrase ?? '', /the API token is not used instead/);
  assert.equal(atlassianNote({ ...base, atlassianState: 'choosing' })?.ok, false);
  assert.match(atlassianNote({ ...base, atlassianState: 'choosing' })?.phrase ?? '', /^An owner still has to choose the Atlassian site of this organization\./);
});

test('an address and a token, or Jira Server, say nothing of Atlassian', () => {
  assert.equal(atlassianNote({ ...base, source: 'token', atlassianState: null, siteUrl: null }), null);
  assert.equal(atlassianNote({ ...base, source: 'server', atlassianState: null, siteUrl: null }), null);
});

test('a connection granted less than Jira needs now says what to reconnect for, and whether the token stands in meanwhile', () => {
  const ungranted = { ...base, atlassianState: null, siteUrl: null, missingScopes: ['manage:jira-project', 'write:issue:jira-software'] };
  const withToken = reconnectNote({ ...ungranted, source: 'token', tokenHint: '…1234' });
  const without = reconnectNote({ ...ungranted, source: 'none', configured: false });

  assert.equal(withToken?.ok, false);
  assert.deepEqual(withToken?.values, { scopes: 'manage:jira-project, write:issue:jira-software' });
  assert.match(withToken?.phrase ?? '', /^Reconnect to Atlassian to grant \{scopes\}.*uses the address, e-mail and token below\.$/);
  assert.match(without?.phrase ?? '', /^Reconnect to Atlassian to grant \{scopes\}.*nothing is read from Jira or sent to it\.$/);
  assert.equal(reconnectNote(base), null);
  assert.equal(reconnectNote({ ...base, source: 'token', atlassianState: null, siteUrl: null }), null);
});

test('every phrase about the connection has Polish', () => {
  const ungranted = { ...base, missingScopes: ['manage:jira-project'] };
  const notes = [
    ...(['connected', 'choosing', 'broken'] as const).map((state) => atlassianNote({ ...base, atlassianState: state })?.phrase ?? ''),
    ...(['token', 'none'] as const).map((source) => reconnectNote({ ...ungranted, source })?.phrase ?? ''),
  ];
  const page = readFileSync(new URL('../../web/index.tsx', import.meta.url), 'utf8');
  const shown = [...page.matchAll(/\bt\(\s*(?:'((?:[^'\\]|\\.)*)'|"((?:[^"\\]|\\.)*)")/g)].map((match) => match[1] ?? match[2]).filter((phrase) => /Atlassian|unused token/.test(phrase));

  assert.ok(shown.length >= 2);
  assert.deepEqual([...notes, ...shown].filter((phrase) => !(phrase in polish)), []);
});

// Jira's webhooks (TEAM-57).

test('registered webhooks say how many projects they cover and when they run out, and that those are checked hourly while they work', () => {
  const note = webhookNote(base);

  assert.equal(note?.ok, true);
  assert.deepEqual(note?.values, { projects: '2', expires: '2027-01-07T12:00:00.000Z' });
  assert.equal(note?.leftOut, null);
  assert.equal(note?.retrying, null);
  assert.match(note?.phrase ?? '', /^Jira's webhooks are registered: .*checked once an hour\./);
});

test('registered webhooks that fell silent say the projects are read every 5 minutes until one speaks', () => {
  const silent = webhookNote({ ...base, webhook: { ...base.webhook, live: false } });

  assert.equal(silent?.ok, true);
  assert.deepEqual(silent?.values, { projects: '2', expires: '2027-01-07T12:00:00.000Z' });
  assert.match(silent?.phrase ?? '', /in the last 2 hours, so the projects read Jira every 5 minutes until one does\./);
});

test('a refresh that failed for a moment is a warning beside the registered webhooks, not a failure', () => {
  const note = webhookNote({ ...base, webhook: { ...base.webhook, retrying: 'Jira refused the change' } });

  assert.equal(note?.ok, true);
  assert.equal(note?.reason, null);
  assert.match(note?.phrase ?? '', /^Jira's webhooks are registered/);
  assert.equal(note?.retrying?.reason, 'Jira refused the change');
  assert.deepEqual(note?.retrying?.values, { expires: '2027-01-07T12:00:00.000Z' });
  assert.match(note?.retrying?.phrase ?? '', /\{reason\}.*until they run out on \{expires\}.*tried again/);
  assert.match(note?.retrying?.phrase ?? '', /^Refreshing them failed just now/);
  assert.doesNotMatch(note?.retrying?.phrase ?? '', /not working/);
});

test('registered webhooks without a failed refresh show no warning, whether the server leaves `retrying` out or sends null', () => {
  // Left out by this server when no refresh failed, and by one older than the field.
  assert.equal('retrying' in base.webhook, false);
  assert.equal(webhookNote(base)?.retrying, null);
  assert.equal(webhookNote({ ...base, webhook: { ...base.webhook, retrying: undefined } })?.retrying, null);
  // Null, as a server between the two sent it.
  const sentNull = { ...base, webhook: { ...base.webhook, retrying: null as unknown as undefined } };
  assert.equal(webhookNote(sentNull)?.retrying, null);
  assert.equal(webhookNote(sentNull)?.ok, true);
});

test('failed webhooks are a problem that carries the server\'s reason, and the timer goes on', () => {
  const failed = webhookNote({ ...base, webhook: { ...base.webhook, state: 'failed', error: 'Jira refused the change', live: false } });

  assert.equal(failed?.ok, false);
  assert.equal(failed?.reason, 'Jira refused the change');
  assert.match(failed?.phrase ?? '', /\{reason\}.*every 5 minutes\.$/);
});

test('projects Jira took no webhook for are named, and Data Center or a token say they read Jira every 5 minutes', () => {
  assert.deepEqual(webhookNote({ ...base, webhook: { ...base.webhook, leftOut: 3 } })?.leftOut?.values, { count: '3' });
  assert.match(webhookNote({ ...base, source: 'server', atlassianState: null })?.phrase ?? '', /^Jira Server and Data Center send no webhooks.*every 5 minutes\.$/);
  assert.match(webhookNote({ ...base, source: 'token', atlassianState: null })?.phrase ?? '', /^Jira Cloud with an API token sends no webhooks.*every 5 minutes\./);
  assert.equal(webhookNote({ ...base, source: 'none', atlassianState: null, configured: false }), null);
  assert.equal(webhookNote({ ...base, webhook: { ...base.webhook, state: 'pending' } })?.ok, true);
  assert.match(webhookNote({ ...base, webhook: { ...base.webhook, state: 'polling' } })?.phrase ?? '', /no webhook is registered/);
});

test('each project says how it is kept in step with Jira', () => {
  assert.match(freshnessPhrase('webhooks'), /webhooks .*once an hour/);
  assert.equal(freshnessPhrase('polling'), 'Read from Jira every 5 minutes.');
  assert.match(freshnessPhrase('never'), /^Not read from Jira by itself/);

  const page = readFileSync(new URL('../../web/index.tsx', import.meta.url), 'utf8');

  assert.ok(page.includes('{project.freshness && <p className="muted">{t(freshnessPhrase(project.freshness))}</p>}'));
});

test('every phrase about the webhooks has Polish', () => {
  const states = ['registered', 'pending', 'failed', 'polling'] as const;
  const notes = [
    ...states.flatMap((state) => [true, false].map((live) => webhookNote({ ...base, webhook: { ...base.webhook, state, leftOut: 1, live } }))),
    webhookNote({ ...base, source: 'server' }),
    webhookNote({ ...base, source: 'token' }),
    webhookNote({ ...base, webhook: { ...base.webhook, retrying: 'Jira refused the change' } }),
  ].flatMap((note) => [note?.phrase ?? '', note?.leftOut?.phrase ?? '', note?.retrying?.phrase ?? ''].filter(Boolean));
  const kept = (['webhooks', 'polling', 'never'] as const).map(freshnessPhrase);
  const page = readFileSync(new URL('../../web/index.tsx', import.meta.url), 'utf8');

  assert.ok(page.includes("t('Jira last sent a change {when}.'"));
  assert.deepEqual([...notes, ...kept, 'Jira last sent a change {when}.'].filter((phrase) => !(phrase in polish)), []);
});
