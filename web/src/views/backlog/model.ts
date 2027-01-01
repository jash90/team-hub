import type { Backlog } from '../../bindings/Backlog.ts';
import type { IssueRow } from '../../bindings/IssueRow.ts';
import type { Project } from '../../bindings/Project.ts';
import type { DropSpot } from '../../components/dnd.ts';
import { epicOf, matchesFilter, type IssueFilter } from '../issue-filter.ts';

/** The choice that keeps the issues without an epic; `null` keeps every issue. */
export const NO_EPIC = '';

export type Gap = 'estimate' | 'assignee' | 'epic';

export const GAPS: Gap[] = ['estimate', 'assignee', 'epic'];

export function isDone(project: Project, issue: IssueRow): boolean {
  return project.statuses.find((status) => status.id === issue.statusId)?.category === 'done';
}

/** What an unfinished issue still lacks; finished work lacks nothing. */
export function gapsOf(project: Project, issue: IssueRow, hasEpics: boolean): Gap[] {
  if (isDone(project, issue)) {
    return [];
  }

  return GAPS.filter((gap) => (gap === 'estimate' ? issue.points === null : gap === 'assignee' ? issue.assigneeId === null : hasEpics && issue.parentKey === null));
}

export function backlogRows(project: Project, all: IssueRow[], filter: IssueFilter, epic: string | null, gap: Gap | null, hasEpics: boolean) {
  // Readiness counts include every gap, even while one gap narrows the rows.
  const scope = all.filter((issue) => matchesFilter(issue, filter) && (epic === null || (epicOf(issue, all)[0] ?? NO_EPIC) === epic));
  const visible = new Set((gap === null ? scope : scope.filter((issue) => gapsOf(project, issue, hasEpics).includes(gap))).map((issue) => issue.key));

  return { scope, shows: (issue: IssueRow) => visible.has(issue.key) };
}

export function planMove(current: Backlog, moved: IssueRow, spot: DropSpot) {
  const key = moved.key;
  // A kanban board has no sprints to plan: what is moved there keeps the one it may have.
  const sprintId = current.board ? moved.sprintId : spot.zone === 'backlog' ? null : Number(spot.zone);
  const wasOnBoard = current.board?.some((issue) => issue.key === key);
  const onBoard = current.board ? spot.zone === 'board' : undefined;
  const place = (issues: IssueRow[], here: boolean) => {
    const without = issues.filter((issue) => issue.key !== key);

    if (!here) {
      return without;
    }

    const index = spot.beforeKey ? without.findIndex((issue) => issue.key === spot.beforeKey) : -1;
    const at = index === -1 ? without.length : index;

    return [...without.slice(0, at), { ...moved, sprintId }, ...without.slice(at)];
  };

  const next = {
    sprints: current.sprints.map((entry) => ({ ...entry, issues: place(entry.issues, entry.sprint.id === sprintId) })),
    board: current.board && place(current.board, onBoard === true),
    backlog: place(current.backlog, spot.zone === 'backlog'),
  };
  const request = {
    sprintId: sprintId === moved.sprintId ? undefined : sprintId,
    onBoard: onBoard === wasOnBoard ? undefined : onBoard,
    afterKey: spot.afterKey,
    beforeKey: spot.beforeKey,
  };

  return { next, request };
}
