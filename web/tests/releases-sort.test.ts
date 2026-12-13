// How the Releases view orders its versions (`web/src/views/releases-sort.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { Version } from '../src/bindings/Version.ts';
import { DEFAULT_RELEASE_SORT, RELEASE_ORDER, compareVersionNames, readReleaseSort, sortVersions, type ReleaseSort } from '../src/views/releases-sort.ts';

let nextId = 1;

function version(name: string, fields: Partial<Version> = {}): Version {
  return {
    id: nextId++,
    projectId: 1,
    name,
    description: '',
    startDate: null,
    releaseDate: null,
    released: false,
    releasedAt: null,
    archived: false,
    counts: { total: 0, todo: 0, inProgress: 0, done: 0 },
    ...fields,
  };
}

const names = (versions: Version[]) => versions.map((each) => each.name);
const by = (key: ReleaseSort['key'], direction: ReleaseSort['direction']): ReleaseSort => ({ key, direction });

test('the default order is the server one: unreleased first, by release date, no date last, then id', () => {
  const versions = [
    version('shipped-late', { released: true, releaseDate: '2026-03-01' }),
    version('undated'),
    version('next', { releaseDate: '2026-12-20' }),
    version('shipped-early', { released: true, releaseDate: '2026-01-01' }),
    version('soon', { releaseDate: '2026-12-15' }),
    version('undated-too'),
    version('shipped-undated', { released: true }),
  ];

  assert.deepEqual(names(sortVersions(versions, RELEASE_ORDER)), ['soon', 'next', 'undated', 'undated-too', 'shipped-early', 'shipped-late', 'shipped-undated']);
});

test('release date descending keeps unreleased first and the undated last', () => {
  const versions = [version('a', { releaseDate: '2026-01-01' }), version('b'), version('c', { releaseDate: '2026-06-01' }), version('d', { released: true, releaseDate: '2025-01-01' }), version('e', { released: true, releaseDate: '2025-06-01' })];

  assert.deepEqual(names(sortVersions(versions, by('release', 'desc'))), ['c', 'a', 'b', 'e', 'd']);
});

test('names sort naturally: 0.7.2 before 0.7.10', () => {
  assert.ok(compareVersionNames('0.7.2', '0.7.10') < 0);
  assert.ok(compareVersionNames('1.9', '1.10') < 0);
  assert.equal(compareVersionNames('V1', 'v1'), 0);

  const versions = [version('0.7.10'), version('0.8.0', { released: true }), version('0.7.2'), version('0.7.9')];

  assert.deepEqual(names(sortVersions(versions, by('name', 'asc'))), ['0.7.2', '0.7.9', '0.7.10', '0.8.0']);
  assert.deepEqual(names(sortVersions(versions, by('name', 'desc'))), ['0.8.0', '0.7.10', '0.7.9', '0.7.2']);
});

test('start date puts versions without one last in both directions, by name among themselves', () => {
  const versions = [version('none'), version('may', { startDate: '2026-05-01' }), version('jan', { startDate: '2026-01-01', released: true }), version('none-too')];

  assert.deepEqual(names(sortVersions(versions, by('start', 'asc'))), ['jan', 'may', 'none', 'none-too']);
  assert.deepEqual(names(sortVersions(versions, by('start', 'desc'))), ['may', 'jan', 'none-too', 'none']);
});

test('the id settles ties', () => {
  const first = version('same', { releaseDate: '2026-01-01' });
  const second = version('same', { releaseDate: '2026-01-01' });

  assert.deepEqual(sortVersions([second, first], by('name', 'desc')), [first, second]);
  assert.deepEqual(sortVersions([second, first], by('release', 'desc')), [first, second]);
});

test('sorting returns a new array and leaves the input as it was', () => {
  const versions = [version('2'), version('1')];
  const before = [...versions];

  sortVersions(versions, by('name', 'asc'));
  assert.deepEqual(versions, before);
});

test('a stored choice is read back, and anything unknown falls back to the default: newest first', () => {
  assert.deepEqual(DEFAULT_RELEASE_SORT, by('release', 'desc'));
  assert.deepEqual(readReleaseSort({ key: 'name', direction: 'desc' }), by('name', 'desc'));
  assert.deepEqual(readReleaseSort({ key: 'release', direction: 'asc' }), RELEASE_ORDER);
  assert.deepEqual(readReleaseSort({ key: 'start', direction: 'sideways' }), by('start', 'asc'));
  assert.deepEqual(readReleaseSort({ key: 'board', direction: 'asc' }), DEFAULT_RELEASE_SORT);
  assert.deepEqual(readReleaseSort(null), DEFAULT_RELEASE_SORT);
  assert.deepEqual(readReleaseSort(3), DEFAULT_RELEASE_SORT);
  assert.deepEqual(readReleaseSort('name'), DEFAULT_RELEASE_SORT);
});

test('versions of the same date follow their names in the chosen direction, whatever their ids', () => {
  // Formendo: 1.0.97 and 1.0.98 were both released on 2026-12-11, and created in that order.
  const versions = [
    version('1.0.96', { released: true, releaseDate: '2026-12-10' }),
    version('1.0.98', { released: true, releaseDate: '2026-12-11' }),
    version('1.0.97', { released: true, releaseDate: '2026-12-11' }),
    version('1.0.99', { releaseDate: '2026-12-12' }),
    version('1.0.10', { released: true, releaseDate: '2026-12-11' }),
  ];

  assert.deepEqual(names(sortVersions(versions, by('release', 'desc'))), ['1.0.99', '1.0.98', '1.0.97', '1.0.10', '1.0.96']);
  assert.deepEqual(names(sortVersions(versions, by('release', 'asc'))), ['1.0.99', '1.0.96', '1.0.10', '1.0.97', '1.0.98']);
  assert.deepEqual(names(sortVersions([version('b', { startDate: '2026-01-01' }), version('a', { startDate: '2026-01-01' })], by('start', 'desc'))), ['b', 'a']);
});
