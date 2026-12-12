import type { E2eJob } from '@/bindings/E2eJob.ts';

export function jobList<T extends Pick<E2eJob, 'kind' | 'state' | 'id'>>(jobs: T[]) {
  const running: T[] = [];
  const queued: T[] = [];
  const history: T[] = [];

  for (const job of jobs) {
    if (job.state === 'running' || job.state === 'claimed') {
      running.push(job);
    } else if (job.state === 'queued') {
      queued.push(job);
    } else if (job.kind !== 'list' || job.state !== 'succeeded') {
      // Successful listings are already shown in the run dialog.
      history.push(job);
    }
  }

  // The runner takes the oldest eligible job first. Keep history newest first.
  queued.sort((a, b) => a.id - b.id);
  return { running, queued, history };
}

export const PAGE_SIZE = 10;

/** Running jobs stay pinned. Clamp the page if a live update shrinks the queue. */
export function jobPage<T>(items: T[], requested: number) {
  const pages = Math.max(1, Math.ceil(items.length / PAGE_SIZE));
  const page = Math.max(1, Math.min(requested, pages));
  const start = (page - 1) * PAGE_SIZE;
  return { page, pages, rows: items.slice(start, start + PAGE_SIZE) };
}
