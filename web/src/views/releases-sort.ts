// How the Releases view orders its versions. Kept free of runtime imports (no i18n, no React)
// so that `node --test` can load it directly; the labels live in `releases.tsx`.
//
// The server's order (`services/versions.rs`) is also what the version pickers show, so it stays
// as it is; the view sorts on its own.
import type { Version } from '../bindings/Version.ts';

/** `release` is the server's order: unreleased first, then by release date. */
export type ReleaseSortKey = 'release' | 'name' | 'start';
export type ReleaseSortDirection = 'asc' | 'desc';
export type ReleaseSort = { key: ReleaseSortKey; direction: ReleaseSortDirection };

export const RELEASE_SORT_KEYS: readonly ReleaseSortKey[] = ['release', 'name', 'start'];
export const RELEASE_ORDER: ReleaseSort = { key: 'release', direction: 'asc' };
/** What the view starts with: unreleased first, then the newest released. */
export const DEFAULT_RELEASE_SORT: ReleaseSort = { key: 'release', direction: 'desc' };

/** What `useStored` gave back, checked: anything unknown falls back to the default. */
export function readReleaseSort(stored: unknown): ReleaseSort {
  if (typeof stored !== 'object' || stored === null) {
    return DEFAULT_RELEASE_SORT;
  }

  const { key, direction } = stored as Record<string, unknown>;

  if (!RELEASE_SORT_KEYS.includes(key as ReleaseSortKey)) {
    return DEFAULT_RELEASE_SORT;
  }

  return { key: key as ReleaseSortKey, direction: direction === 'desc' ? 'desc' : 'asc' };
}

const names = new Intl.Collator('en', { numeric: true, sensitivity: 'base' });

/** Names compared the way people read version numbers: 0.7.2 before 0.7.10. */
export function compareVersionNames(left: string, right: string): number {
  return names.compare(left, right);
}

/** Two optional dates (YYYY-MM-DD), the missing one last whichever the direction. */
function compareDates(left: string | null, right: string | null, sign: number): number {
  if (left === right) {
    return 0;
  }

  if (left === null) {
    return 1;
  }

  if (right === null) {
    return -1;
  }

  return (left < right ? -1 : 1) * sign;
}

/**
 * The versions in the chosen order, as a new array. By release date, unreleased versions come
 * first in both directions, like the server's order; by name or start date there are no groups.
 * Versions of the same date follow their names in the same direction (1.0.98 before 1.0.97 when
 * descending), and the id settles what is still equal.
 */
export function sortVersions(versions: readonly Version[], sort: ReleaseSort): Version[] {
  const sign = sort.direction === 'asc' ? 1 : -1;

  const compare = (left: Version, right: Version): number => {
    switch (sort.key) {
      case 'release':
        if (left.released !== right.released) {
          return left.released ? 1 : -1;
        }

        return compareDates(left.releaseDate, right.releaseDate, sign);
      case 'name':
        return compareVersionNames(left.name, right.name) * sign;
      case 'start':
        return compareDates(left.startDate, right.startDate, sign);
    }
  };

  const byName = (left: Version, right: Version): number => (sort.key === 'name' ? 0 : compareVersionNames(left.name, right.name) * sign);

  return [...versions].sort((left, right) => compare(left, right) || byName(left, right) || left.id - right.id);
}
