import type { IssueRow } from '../../bindings/IssueRow.ts';
import type { Project } from '../../bindings/Project.ts';
import type { StatusCategory } from '../../bindings/StatusCategory.ts';

export function transitionTargets(project: Project, from: number) {
  return project.strictWorkflow
    ? project.transitions.filter((move) => move.fromStatusId === null || move.fromStatusId === from).map((move) => move.toStatusId)
    : undefined;
}

export function groupResults(issues: IssueRow[], projects: Map<number, Project>) {
  const columns: Record<StatusCategory | 'unknown', IssueRow[]> = { todo: [], in_progress: [], done: [], unknown: [] };
  for (const issue of issues) {
    const status = projects.get(issue.projectId)?.statuses.find((candidate) => candidate.id === issue.statusId);
    columns[status?.category ?? 'unknown'].push(issue);
  }
  return columns;
}
