// How the Jira settings speak of the keys of issues made here, and of Jira's issues whose key is taken here (`modules/jira/web/connection.ts`, TEAM-85).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { clashNote, keysNote, SEPARATE_RANGE } from '../../web/connection.ts';
import { polish } from '../../web/pl.ts';

type Clash = Parameters<typeof clashNote>[0]['clashes'][number];

const clash: Clash = { remoteKey: 'PDF-5', issueKey: 'PDF-5', summary: 'Made here', since: '2026-12-09T15:04:51.818Z' };

test('the first key of the separate range is the server\'s', () => {
  const app = readFileSync(new URL('../../../../crates/hub-app/src/app.rs', import.meta.url), 'utf8');
  const range = app.match(/pub const SEPARATE_RANGE: i64 = ([\d_]+);/)?.[1];

  assert.equal(Number(range?.replaceAll('_', '')), SEPARATE_RANGE);
});

test('a project that only reads Jira says its new issues get keys from the separate range, one synced both ways says Jira gives them', () => {
  const readOnly = keysNote({ on: false, projectKey: 'PDF' });

  assert.equal(readOnly.values.first, 'PDF-100000');
  assert.match(readOnly.phrase, /\{first\} up, which Jira does not give/);
  assert.deepEqual(keysNote({ on: true, projectKey: 'PDF' }), { ok: true, phrase: 'Issues made here get their keys from Jira.', values: {} });
});

test('key clashes are listed only when there are some', () => {
  assert.equal(clashNote({ clashes: [] }), null);

  const note = clashNote({ clashes: [clash] });

  assert.equal(note?.title, 'Not read from Jira: the key is taken here');
  assert.match(note?.lead ?? '', /once the issue here is deleted/);
});

test('the page lists each clash with Jira\'s key, the issue here and since when, for every tied project', () => {
  const page = readFileSync(new URL('../../web/index.tsx', import.meta.url), 'utf8');
  const project = page.slice(page.indexOf('function WriteBackProject'));
  const table = project.slice(project.indexOf('{clash && ('), project.indexOf('{project.conflicts.length > 0'));

  // Not inside a block that only a project synced both ways shows.
  assert.ok(project.indexOf('{clash && (') > 0 && project.indexOf('{clash && (') < project.indexOf('{project.conflicts.length > 0'));
  assert.doesNotMatch(table, /project\.on/);

  for (const shown of ['taken.remoteKey', 'taken.issueKey', 'taken.summary', 'timeAgo(taken.since)', "t('Key in Jira')", "t('Issue here')", "t('Waiting since')"]) {
    assert.ok(table.includes(shown), shown);
  }
});

test('every phrase about keys and key clashes has Polish', () => {
  const note = clashNote({ clashes: [clash] });
  const phrases = [
    keysNote({ on: false, projectKey: 'PDF' }).phrase,
    keysNote({ on: true, projectKey: 'PDF' }).phrase,
    note?.title ?? '',
    note?.lead ?? '',
    'Key in Jira',
    'Issue here',
    'Waiting since',
  ];

  assert.deepEqual(phrases.filter((phrase) => !(phrase in polish)), []);
  assert.match(polish[phrases[0]], /\{first\}/);
});
