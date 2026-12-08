// How the Jira settings speak of the organization's Atlassian connection (`modules/jira/web/connection.ts`, TEAM-56).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { atlassianNote, reconnectNote } from '../../web/connection.ts';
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
