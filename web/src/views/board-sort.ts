// How the board orders the cards of a column. Kept free of runtime imports (no i18n, no React)
// so that `node --test` can load it directly; the labels live in `board.tsx`.
import type { IssueRow } from '../bindings/IssueRow.ts';

/** `board` is the manual order (rank) the server sends; the others sort by a field of the issue. */
export type SortKey = 'board' | 'created' | 'updated' | 'resolved' | 'due' | 'priority';
export type SortDirection = 'asc' | 'desc';
export type BoardSort = { key: SortKey; direction: SortDirection };

export const SORT_KEYS: readonly SortKey[] = ['board', 'created', 'updated', 'resolved', 'due', 'priority'];
export const BOARD_ORDER: BoardSort = { key: 'board', direction: 'desc' };

/** What `useStored` gave back, checked: anything unknown falls back to the board order. */
export function readSort(stored: unknown): BoardSort {
  if (typeof stored !== 'object' || stored === null) {
    return BOARD_ORDER;
  }

  const { key, direction } = stored as Record<string, unknown>;

  if (!SORT_KEYS.includes(key as SortKey)) {
    return BOARD_ORDER;
  }

  return { key: key as SortKey, direction: direction === 'asc' ? 'asc' : 'desc' };
}

/** True while the cards follow their rank, so dragging may reorder them. */
export function isBoardOrder(sort: BoardSort): boolean {
  return sort.key === 'board';
}

function time(value: string | null): number | null {
  if (value === null) {
    return null;
  }

  const parsed = Date.parse(value);

  return Number.isNaN(parsed) ? null : parsed;
}

/**
 * The number an issue sorts by, or null when it has none (not resolved, no due date). Priority 1
 * is the highest, so it is negated: descending puts the highest priority first, like the newest
 * date first.
 */
function valueOf(issue: IssueRow, key: SortKey): number | null {
  switch (key) {
    case 'created':
      return time(issue.createdAt);
    case 'updated':
      return time(issue.updatedAt);
    case 'resolved':
      return time(issue.resolvedAt);
    case 'due':
      return time(issue.dueDate);
    case 'priority':
      return -issue.priority;
    case 'board':
      return null;
  }
}

/** Rank order, compared byte by byte like the server's `ORDER BY i.rank`; the id settles ties. */
export function compareRank(left: IssueRow, right: IssueRow): number {
  if (left.rank !== right.rank) {
    return left.rank < right.rank ? -1 : 1;
  }

  return left.id - right.id;
}

/**
 * The cards in the chosen order. Issues with no value for the field always go last, whichever the
 * direction; the rank breaks ties. The board order keeps the server's order as it is.
 */
export function sortIssues(issues: IssueRow[], sort: BoardSort): IssueRow[] {
  if (isBoardOrder(sort)) {
    return issues;
  }

  const sign = sort.direction === 'asc' ? 1 : -1;
  const keyed = issues.map((issue) => ({ issue, value: valueOf(issue, sort.key) }));

  keyed.sort((left, right) => {
    if (left.value !== right.value) {
      if (left.value === null) {
        return 1;
      }

      if (right.value === null) {
        return -1;
      }

      return (left.value - right.value) * sign;
    }

    return compareRank(left.issue, right.issue);
  });

  return keyed.map((entry) => entry.issue);
}

/**
 * Where the moved card goes in its new column before the server answers. In board order it lands
 * where it was dropped; while sorted the rank does not change, so it goes back to its rank place
 * and the view sorts the column again.
 */
export function placeInColumn(without: IssueRow[], moved: IssueRow, beforeKey: string | null, sort: BoardSort): IssueRow[] {
  if (!isBoardOrder(sort)) {
    return [...without, moved].sort(compareRank);
  }

  const index = beforeKey ? without.findIndex((issue) => issue.key === beforeKey) : -1;
  const at = index === -1 ? without.length : index;

  return [...without.slice(0, at), moved, ...without.slice(at)];
}

export type MoveBody = { statusId?: number; afterKey?: string | null; beforeKey?: string | null };

/**
 * What to send to `POST /api/issues/{key}/move` for a drop, or null when nothing needs moving.
 * While sorted, the neighbours on screen are in date order, not rank order, so only a new status
 * is sent: the server then keeps the rank.
 */
export function moveBody(sort: BoardSort, fromStatus: number, toStatus: number, spot: { afterKey: string | null; beforeKey: string | null }): MoveBody | null {
  const changed = fromStatus !== toStatus;

  if (!isBoardOrder(sort)) {
    return changed ? { statusId: toStatus } : null;
  }

  return { statusId: changed ? toStatus : undefined, afterKey: spot.afterKey, beforeKey: spot.beforeKey };
}

/**
 * The moved issue as the server will show it, so that a column sorted by updated or resolved date
 * does not jump when the answer comes: updated now, and on a new status resolved now when it is a
 * done status (even coming from another done status), not resolved otherwise.
 */
export function movedRow(issue: IssueRow, statusId: number, assigneeId: number | null, isDone: boolean, now: string): IssueRow {
  const statusChanged = statusId !== issue.statusId;
  const changed = statusChanged || assigneeId !== issue.assigneeId;
  const resolvedAt = statusChanged ? (isDone ? now : null) : issue.resolvedAt;

  return { ...issue, statusId, assigneeId, updatedAt: changed ? now : issue.updatedAt, resolvedAt };
}
