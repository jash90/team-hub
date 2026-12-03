// The tests picked in “Run tests”, as the filter `e2e run` takes: a module's folder (and its
// file right in `tests/`, which the folder does not hold), a file, or `file:line` for one test (`e2e/docs/reference/cli.mdx`, “e2e run”). The runner splits
// the filter into words as a shell would (`apps/desktop/core/src/jobs.rs`, `words`), and the
// server keeps at most `FILTER_MAX` characters of it. Pure, so `node --test` checks it
// (`modules/e2e/tests/web/selection.test.ts`).

import { moduleOf } from './grouping.ts';

/** As many characters as the server keeps of a job's filter (`modules/e2e/src/jobs.rs`). */
export const FILTER_MAX = 500;

/**
 * What a test needs to be picked: an id that tells it apart, and where it is declared. A test
 * a report knew has its number; a test listed on a branch has `file` and title as its id.
 */
export type Pickable<K = number> = { id: K; file: string; line: number | null };

export type Picked =
  /** `filter` is null when nothing or everything is picked: the whole suite runs. */
  | { filter: string | null; error: null }
  /** Single tests that add up to more than the server keeps. */
  | { filter: string; error: 'too-long' }
  /** Only tests without a line were picked: nothing says which to run, and none must not mean all. */
  | { filter: null; error: 'no-lines' };

/** One word for the runner: quoted when it holds a space or a quote, as a shell would read it. */
export function quoteWord(word: string): string {
  return /^[\w./:@+=,-]+$/.test(word) ? word : `'${word.replaceAll("'", `'\\''`)}'`;
}

/** Whether a test can be picked on its own: `file:line` needs its line. */
export function pickable(test: { line: number | null }): boolean {
  return test.line !== null && test.line > 0;
}

/**
 * The shortest filter for the picked tests: a module whose tests are all picked is its folder
 * plus its file right in `tests/` (the folder alone when that is all it has, the file alone
 * when the module is only that file), a file whose tests are all picked is the file, and any
 * other picked test is `file:line`. A picked test without a line is left out; the picker does
 * not offer it on its own. Setup tests are not passed in: the runner runs those a test needs.
 */
export function filterOf<K>(tests: Pickable<K>[], picked: ReadonlySet<K>): Picked {
  const chosen = tests.filter((test) => picked.has(test.id));

  if (chosen.length === 0 || chosen.length === tests.length) {
    return { filter: null, error: null };
  }

  const all = (list: Pickable<K>[]) => list.every((test) => picked.has(test.id));
  const byModule = new Map<string, Map<string, Pickable<K>[]>>();

  for (const test of tests) {
    const key = moduleOf(test.file)?.dir ?? '';
    const files = byModule.get(key) ?? new Map<string, Pickable<K>[]>();

    files.set(test.file, [...(files.get(test.file) ?? []), test]);
    byModule.set(key, files);
  }

  const words: string[] = [];

  for (const [dir, files] of [...byModule].sort((a, b) => a[0].localeCompare(b[0]))) {
    const tested = [...files.values()].flat();

    if (dir !== '' && all(tested)) {
      const paths = [...files.keys()];

      if (paths.some((file) => file.startsWith(`${dir}/`))) {
        words.push(dir);
      }

      words.push(...paths.filter((file) => !file.startsWith(`${dir}/`)).sort());
      continue;
    }

    for (const [file, list] of [...files].sort((a, b) => a[0].localeCompare(b[0]))) {
      if (all(list)) {
        words.push(file);
        continue;
      }

      const lines = new Set(list.filter((test) => picked.has(test.id) && pickable(test)).map((test) => test.line ?? 0));

      for (const line of [...lines].sort((a, b) => a - b)) {
        words.push(`${file}:${line}`);
      }
    }
  }

  const filter = words.map(quoteWord).join(' ');

  if (filter === '') {
    return { filter: null, error: 'no-lines' };
  }

  return filter.length > FILTER_MAX ? { filter, error: 'too-long' } : { filter, error: null };
}

/** A test as a run picks it, with the folder of the suite it is in (null: a list without suites). */
export type SuitePickable<K> = Pickable<K> & { suite: string | null };

/** One job of a run: the suite it runs in (null: the runner finds it) and its filter. */
export type SuiteJob = { suite: string | null; filter: string | null };

export type PlannedJobs =
  | { jobs: SuiteJob[]; error: null }
  /** The picked tests of `suite` cannot be one filter (see `Picked`). */
  | { jobs: SuiteJob[]; error: 'too-long' | 'no-lines'; suite: string | null };

/** The suites of the tests, in order: a test's `file` is relative to its suite's folder. */
export function suitesOf(tests: { suite: string | null }[]): (string | null)[] {
  return [...new Set(tests.map((test) => test.suite))].sort((a, b) => (a ?? '').localeCompare(b ?? ''));
}

/**
 * The jobs a run makes, one per suite (`docs/e2e-jobs.md` → "Finding the suites"): a job runs in
 * one suite, so the picked tests of each suite are its own filter. A suite nothing was picked in
 * makes no job, unless nothing was picked at all: then every suite runs whole.
 */
export function jobsOf<K>(tests: SuitePickable<K>[], picked: ReadonlySet<K>): PlannedJobs {
  const suites = suitesOf(tests);

  if (suites.length === 0) {
    return { jobs: [{ suite: null, filter: null }], error: null };
  }

  const anything = tests.some((test) => picked.has(test.id));
  const jobs: SuiteJob[] = [];

  for (const suite of suites) {
    const own = tests.filter((test) => test.suite === suite);

    if (anything && !own.some((test) => picked.has(test.id))) {
      continue;
    }

    const result = filterOf(own, picked);

    if (result.error !== null) {
      return { jobs: [], error: result.error, suite };
    }

    jobs.push({ suite, filter: result.filter });
  }

  return { jobs, error: null };
}
