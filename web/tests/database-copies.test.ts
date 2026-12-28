// What Settings → Storage says of the copies of the database (`src/views/settings-storage.tsx`,
// TEAM-180), and the usage bar with a quota as it was set.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The views pull in the router, which listens to the browser when it loads; choosing a language
// reloads the page.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/settings/storage', search: '', reload: () => undefined },
});

const { DatabaseCopiesNote, Usage } = await import('../src/views/settings-storage.tsx');
const { setLanguage } = await import('../src/i18n/index.ts');

const MB = 1024 ** 2;
const GB = 1024 ** 3;
const hoursAgo = (hours: number) => new Date(Date.now() - hours * 3600 * 1000).toISOString();
// Sizes and short words keep to their neighbours with a no-break space.
const note = (daily: number, hours?: number) =>
  render(h(DatabaseCopiesNote, { copies: { daily, count: hours === undefined ? 0 : 7, newest: hours === undefined ? null : { madeAt: hoursAgo(hours), bytes: 118 * MB } } })).replaceAll('\u00a0', ' ');
const inPolish = (html: () => string) => {
  setLanguage('pl');
  const polish = html();
  setLanguage('en');

  return polish;
};

test('the newest copy shows with its age, its size and how many there are, and that they share the disk', () => {
  const html = note(7, 5);
  assert.match(html, /Newest copy of the database: .+ \(5 hours ago\), 118 MB\. Copies kept: 7\./);
  assert.match(html, /do not replace one kept elsewhere/);
  assert.doesNotMatch(html, /storage-full|off/);

  assert.match(inPolish(() => note(7, 5)), /Najnowsza kopia bazy danych: .+ \(5 godzin temu\), 118 MB\. Liczba kopii: 7\./);
});

test('a newest copy older than 48 hours is a warning while daily copies are on, and none is one from the start', () => {
  assert.doesNotMatch(note(7, 47.9), /storage-full/);
  assert.match(note(7, 48.1), /storage-full.+No copy of the database for more than 48 hours/);
  assert.match(note(1), /storage-full.+There is no copy of the database yet/);
  assert.doesNotMatch(note(1), /Newest copy|do not replace/);

  assert.match(inPolish(() => note(7, 49)), /Od ponad 48 godzin nie powstała żadna kopia bazy danych/);
  assert.match(inPolish(() => note(7)), /Nie ma jeszcze żadnej kopii bazy danych/);
});

test('switched off, the server says so and warns of nothing, since the hosting may make its own', () => {
  for (const html of [note(0), note(0, 500)]) {
    assert.match(html, /Daily copies of the database are off \(TEAM_HUB_BACKUPS=0\).+such as your hosting/);
    assert.doesNotMatch(html, /storage-full/);
  }

  assert.match(note(0, 500), /Newest copy of the database/, 'a copy from before an update is still there');
  assert.match(inPolish(() => note(0)), /Codzienne kopie bazy danych są wyłączone/);
});

test('the usage bar writes the quota with two decimals, as the field beside it does', () => {
  const bar = () => render(h(Usage, { storage: { usedBytes: 0.55 * GB, quotaBytes: 1.25 * GB } })).replaceAll('\u00a0', ' ');

  assert.match(bar(), />563\.2 MB of 1\.25 GB</);
  assert.match(inPolish(bar), />563,2 MB z 1,25 GB</);

  // Every other quota of the page too, so the same one never reads two ways in a row of a table.
  const source = readFileSync(new URL('../src/views/settings-storage.tsx', import.meta.url), 'utf8');
  const quotas = [...source.matchAll(/formatSize\(\w+\.\w*[qQ]uotaBytes(.*?)\)/g)].map((match) => match[1]);
  assert.ok(quotas.length >= 4 && quotas.every((decimals) => decimals === ', 2'), `${quotas}`);
});
