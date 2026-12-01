// Tests ordered as a project lays them out: a module (the first folder under `tests/`, or a
// file right in `tests/` by its name), its files, and in each file the describe blocks. Pure, so `node --test` checks it without a
// browser (`modules/e2e/tests/web/grouping.test.ts`).

import type { E2eStatus } from '@/bindings/E2eStatus.ts';

/** What a title is joined with: the describe titles, then the test's own (`report.rs`). */
export const TITLE_SEPARATOR = ' > ';
/** The folder under which each first folder is a module. */
const TESTS_FOLDER = 'tests';

/** A module: its name, and its folder under `tests/` (which a file right in `tests/` is not in). */
export type ModuleRef = { name: string; dir: string };

/** Something with a file, a title and a result: a test of the project, or a result of a run. */
export type Grouped = { file: string; title: string; status: E2eStatus | null };

/** How many tests have each result; `none` counts the ones that have not run yet. */
export type Counts = Record<E2eStatus | 'none', number>;

export type DescribeGroup<T> = { describe: string[]; items: T[] };
export type FileGroup<T> = { file: string; items: T[]; counts: Counts; describes: DescribeGroup<T>[] };
/** `module` is null for the files outside `tests/`. */
export type ModuleGroup<T> = { module: ModuleRef | null; key: string; items: T[]; counts: Counts; files: FileGroup<T>[] };

/** The worst result first: what needs reading is at the top. */
const RANK: Record<E2eStatus | 'none', number> = { failed: 0, flaky: 1, passed: 2, none: 3, skipped: 4 };

/**
 * The module a file belongs to: `tests/clients/list.e2e.ts` → `clients`, and a file right in
 * `tests/` by its name, `tests/clients.e2e.ts` → `clients`, so the two share a module. Files
 * outside `tests/` have none.
 */
export function moduleOf(file: string): ModuleRef | null {
  const parts = file.split('/').filter((part) => part !== '' && part !== '.');

  if (parts.length < 2 || parts[0] !== TESTS_FOLDER) {
    return null;
  }

  const name = parts.length === 2 ? parts[1].split('.')[0] : parts[1];

  return name === '' ? null : { name, dir: `${TESTS_FOLDER}/${name}` };
}

/** A file's path as said inside its module: from the module's folder, or its name when it is right in `tests/`. */
export function pathInModule(file: string, module: ModuleRef | null): string {
  if (module && file.startsWith(`${module.dir}/`)) {
    return file.slice(module.dir.length + 1);
  }

  return module ? (file.split('/').pop() ?? file) : file;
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
 * come first, then by name; files outside `tests/` come last. Inside a file the items keep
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
