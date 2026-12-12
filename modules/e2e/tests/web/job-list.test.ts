import assert from 'node:assert/strict';
import { test } from 'node:test';

import { jobList, jobPage } from '../../web/job-list.ts';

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
