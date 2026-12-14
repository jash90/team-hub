import assert from 'node:assert/strict';
import { test } from 'node:test';

import { codexLimitOf, jobList, jobPage, runnerCodexLimit, untilText } from '../../web/job-list.ts';

test('a running exploration stays above 30 newer queued jobs in runner order', () => {
  const jobs = Array.from({ length: 31 }, (_, i) => ({
    id: 78 - i,
    kind: 'explore',
    state: i === 30 ? 'running' : 'queued',
  } as const));
  const { running, queued, history } = jobList(jobs);
  assert.deepEqual(running.map((job) => job.id), [48]);
  assert.deepEqual(queued.map((job) => job.id), Array.from({ length: 30 }, (_, i) => i + 49));
  assert.equal(history.length, 0);
  assert.equal(jobs[0].id, 78);
});

test('claimed jobs remain visible and only successful test listings are omitted from history', () => {
  const { running, history } = jobList([
    { id: 5, kind: 'list', state: 'succeeded' },
    { id: 4, kind: 'list', state: 'failed' },
    { id: 3, kind: 'run', state: 'claimed' },
    { id: 2, kind: 'explore', state: 'cancelled' },
    { id: 1, kind: 'run', state: 'succeeded' },
  ]);
  assert.deepEqual(running.map((job) => job.id), [3]);
  assert.deepEqual(history.map((job) => job.id), [4, 2, 1]);
});

test('ten jobs per page, including a partial last page and a live queue that shrinks', () => {
  const jobs = Array.from({ length: 31 }, (_, i) => i + 1);
  assert.deepEqual([1, 2, 3, 4].flatMap((page) => jobPage(jobs, page).rows), jobs);
  assert.deepEqual(jobPage(jobs, 4), { page: 4, pages: 4, rows: [31] });
  assert.equal(jobPage(jobs.slice(1), 4).page, 3);
  assert.deepEqual(jobPage([], 1), { page: 1, pages: 1, rows: [] });
});

test('a queued exploration on the Codex sign-in waits for its usage limit until the desktop app says, or said when it gave it back', () => {
  const now = Date.parse('2026-12-14T08:00:00Z');
  const laptop = (until: string | null) => ({
    id: 'darias-laptop',
    work: [
      { module: 'agents', what: ['implement'], projects: null, pinnedOnly: false, online: true, lastSeenAt: '', active: [], engines: [], codexLimitedUntil: null },
      { module: 'e2e', what: ['tests'], projects: null, pinnedOnly: true, online: true, lastSeenAt: '', active: [], engines: [], codexLimitedUntil: until },
    ],
  });
  const job = { state: 'queued', onRunner: 'darias-laptop', modelSource: 'codex-login', waitingUntil: null } as const;

  // What the desktop app says now comes first; what it said when it gave the job back is the fallback.
  assert.equal(codexLimitOf(job, [laptop('2026-12-14T08:20:00.000Z')], now), '2026-12-14T08:20:00.000Z');
  assert.equal(codexLimitOf({ ...job, waitingUntil: '2026-12-14T09:00:00.000Z' }, [laptop(null)], now), '2026-12-14T09:00:00.000Z');
  assert.equal(codexLimitOf({ ...job, waitingUntil: '2026-12-14T09:00:00.000Z' }, undefined, now), '2026-12-14T09:00:00.000Z');
  // Gone by, nothing; nor for a job on the organization's key, nor one a runner holds.
  assert.equal(codexLimitOf(job, [laptop('2026-12-14T07:59:00.000Z')], now), null);
  assert.equal(codexLimitOf({ ...job, modelSource: null }, [laptop('2026-12-14T08:20:00.000Z')], now), null);
  assert.equal(codexLimitOf({ ...job, state: 'claimed' }, [laptop('2026-12-14T08:20:00.000Z')], now), null);
  assert.equal(runnerCodexLimit(undefined, now), null);
});

test('the time a limit lasts until is the time of day, with the day when it is not today', () => {
  const now = new Date(2026, 11, 14, 8, 0).getTime();

  assert.equal(untilText(new Date(2026, 11, 14, 9, 20).toISOString(), now, 'en-GB'), '09:20');
  assert.equal(untilText(new Date(2026, 11, 19, 9, 20).toISOString(), now, 'en-GB'), '19 Dec, 09:20');
});
