import type { IssueRow } from '../bindings/IssueRow.ts';

export type IssueFilter = { text: string; assignees: number[]; unassigned: boolean };

export function matchesFilter(issue: IssueRow, filter: IssueFilter): boolean {
  const text = filter.text.trim().toLowerCase();

  if (text && !`${issue.key} ${issue.summary} ${issue.labels.join(' ')}`.toLowerCase().includes(text)) {
    return false;
  }

  if (filter.assignees.length === 0 && !filter.unassigned) {
    return true;
  }

  return issue.assigneeId === null ? filter.unassigned : filter.assignees.includes(issue.assigneeId);
}

/** The epic an issue belongs to: its parent, or for a subtask its parent's parent. */
export function epicOf(issue: IssueRow, all: IssueRow[]): [string | null, string] {
  const parent = issue.parentKey ? all.find((candidate) => candidate.key === issue.parentKey) : undefined;

  if (parent) {
    return [parent.parentKey, parent.parentSummary ?? ''];
  }

  return [issue.parentKey, issue.parentSummary ?? ''];
}
