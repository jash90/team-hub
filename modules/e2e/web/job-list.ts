import type { E2eJob } from '@/bindings/E2eJob.ts';
import type { Runner } from '@/bindings/Runner.ts';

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

/**
 * Until when the e2e work of a runner says its Codex (ChatGPT) sign-in is at its usage limit (TEAM-156),
 * while that is still ahead of `now`; null otherwise. The server says it only to the runner's own person.
 */
export function runnerCodexLimit(runner: Pick<Runner, 'work'> | null | undefined, now: number): string | null {
  const until = runner?.work.find((work) => work.module === 'e2e')?.codexLimitedUntil ?? null;

  return until !== null && Date.parse(until) > now ? until : null;
}

/**
 * Until when a queued exploration on its requester's Codex sign-in waits for the sign-in's usage limit
 * (TEAM-156): what the desktop app it was sent to says now, else what it said when it gave the job back.
 * Null for any other job, and once that time has passed.
 */
export function codexLimitOf(
  job: Pick<E2eJob, 'state' | 'onRunner' | 'modelSource' | 'waitingUntil'>,
  runners: Pick<Runner, 'id' | 'work'>[] | undefined,
  now: number,
): string | null {
  if (job.state !== 'queued' || job.modelSource !== 'codex-login') {
    return null;
  }

  const said = runnerCodexLimit(runners?.find((runner) => runner.id === job.onRunner), now);
  const given = job.waitingUntil !== null && Date.parse(job.waitingUntil) > now ? job.waitingUntil : null;

  return said ?? given;
}

/** A time a limit lasts until, in the interface's locale: "09:20" today, "19 Dec, 09:20" on another day. */
export function untilText(iso: string, now: number, locale: string): string {
  const until = new Date(iso);
  const time = until.toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' });

  return until.toDateString() === new Date(now).toDateString()
    ? time
    : `${until.toLocaleDateString(locale, { day: 'numeric', month: 'short' })}, ${time}`;
}
