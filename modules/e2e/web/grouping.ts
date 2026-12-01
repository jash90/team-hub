// Tests ordered as a project lays them out: a module (the first folder under `tests/`), its
// files, and in each file the describe blocks. Pure, so `node --test` checks it without a
// browser (`modules/e2e/tests/web/grouping.test.ts`).

import type { E2eStatus } from '@/bindings/E2eStatus.ts';

/** What a title is joined with: the describe titles, then the test's own (`report.rs`). */
export const TITLE_SEPARATOR = ' > ';
/** The folder under which each first folder is a module. */
const TESTS_FOLDER = 'tests';

/** A module: its name, and the folder that selects all of it in `e2e run`. */
export type ModuleRef = { name: string; dir: string };

/** Something with a file, a title and a result: a test of the project, or a result of a run. */
export type Grouped = { file: string; title: string; status: E2eStatus | null };

/** How many tests have each result; `none` counts the ones that have not run yet. */
export type Counts = Record<E2eStatus | 'none', number>;

export type DescribeGroup<T> = { describe: string[]; items: T[] };
export type FileGroup<T> = { file: string; items: T[]; counts: Counts; describes: DescribeGroup<T>[] };
/** `module` is null for the files outside any module, such as those right in `tests/`. */
export type ModuleGroup<T> = { module: ModuleRef | null; key: string; items: T[]; counts: Counts; files: FileGroup<T>[] };

/** The worst result first: what needs reading is at the top. */
const RANK: Record<E2eStatus | 'none', number> = { failed: 0, flaky: 1, passed: 2, none: 3, skipped: 4 };

/** The module a file belongs to: `tests/clients/list.e2e.ts` → `clients`. Files right in `tests/` have none. */
export function moduleOf(file: string): ModuleRef | null {
  const parts = file.split('/').filter((part) => part !== '' && part !== '.');

  if (parts.length < 3 || parts[0] !== TESTS_FOLDER) {
    return null;
  }

  return { name: parts[1], dir: `${TESTS_FOLDER}/${parts[1]}` };
}

/** A title's describe titles and the test's own. */
export function splitTitle(title: string): { describe: string[]; own: string } {
  const parts = title.split(TITLE_SEPARATOR);
  const own = parts.pop() ?? title;

  return { describe: parts, own };
}

export function countsOf(items: Grouped[]): Counts {
  const counts: Counts = { failed: 0, flaky: 0, passed: 0, skipped: 0, none: 0 };

  for (const item of items) {
    counts[item.status ?? 'none'] += 1;
  }

  return counts;
}

function worst(items: Grouped[]): number {
  return Math.min(...items.map((item) => RANK[item.status ?? 'none']));
}

/** Items by their describe titles, the blocks in the order they first appear. */
function describesOf<T extends Grouped>(items: T[]): DescribeGroup<T>[] {
  const groups = new Map<string, DescribeGroup<T>>();

  for (const item of items) {
    const { describe } = splitTitle(item.title);
    const key = describe.join(TITLE_SEPARATOR);
    const group = groups.get(key) ?? { describe, items: [] };

    group.items.push(item);
    groups.set(key, group);
  }

  return [...groups.values()];
}

/**
 * Items by module, then file, then describe block. Modules and files with the worst result
 * come first, then by name; files outside a module come last. Inside a file the items keep
 * the order they came in, gathered under their describe titles.
 */
export function groupByModule<T extends Grouped>(items: T[]): ModuleGroup<T>[] {
  const modules = new Map<string, { module: ModuleRef | null; files: Map<string, T[]> }>();

  for (const item of items) {
    const module = moduleOf(item.file);
    const key = module?.dir ?? '';
    const entry = modules.get(key) ?? { module, files: new Map<string, T[]>() };

    entry.files.set(item.file, [...(entry.files.get(item.file) ?? []), item]);
    modules.set(key, entry);
  }

  const groups = [...modules].map(([key, { module, files }]): ModuleGroup<T> => {
    const fileGroups = [...files]
      .map(([file, list]): FileGroup<T> => ({ file, items: list, counts: countsOf(list), describes: describesOf(list) }))
      .sort((a, b) => worst(a.items) - worst(b.items) || a.file.localeCompare(b.file));
    const all = fileGroups.flatMap((file) => file.items);

    return { module, key, items: all, counts: countsOf(all), files: fileGroups };
  });

  return groups.sort((a, b) => Number(a.module === null) - Number(b.module === null) || worst(a.items) - worst(b.items) || a.key.localeCompare(b.key));
}
