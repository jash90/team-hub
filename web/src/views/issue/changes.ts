import type { Issue } from '../../bindings/Issue.ts';
import type { LiveEvent } from '../../session.tsx';

/**
 * Whether a change can alter what the page of `issue` shows (TEAM-195): the issue itself, and what it
 * names beside it: its parent, its subtasks and the issues linked to it, with their statuses. A
 * change made to many issues at once (a sprint completed, a version released, a status deleted) names none
 * of them, so any such change of the project counts.
 */
export function touchesIssue(event: LiveEvent, issue: Issue): boolean {
  const { kind, issueId, payload } = event;
  // The links may lead to other projects, so they are looked at before the project is.
  const near = [issue, ...issue.children, ...issue.links.map((link) => link.issue)];

  if (issueId !== null && (issueId === issue.parentId || near.some((other) => other.id === issueId))) {
    return true;
  }

  // What is deleted has only its key left to be known by.
  if (kind === 'issue.deleted') {
    return payload.key === issue.parentKey || near.some((other) => other.key === payload.key);
  }

  // Neither names a project: what the modules add to the page, and the page with its project.
  if (kind === 'instance.modules' || kind === 'project.deleted') {
    return true;
  }

  if (event.projectId !== issue.projectId) {
    return false;
  }

  // A new subtask, or one moved here, names neither its old parent nor its new one.
  const newSubtask = kind === 'issue.created' || kind === 'jira.issue' || (kind === 'issue.updated' && Array.isArray(payload.fields) && payload.fields.includes('parent'));

  return newSubtask || kind === 'project.updated' || kind === 'github.synced' || kind.startsWith('sprint.') || kind.startsWith('version.');
}
