import { api } from './api.ts';
import type { IssueRow } from './bindings/IssueRow.ts';
import type { Project } from './bindings/Project.ts';

/** The names of the project's epic types: a project from elsewhere may call them anything. */
function epicTypes(project: Project): string[] {
  return project.types.filter((type) => type.level === 'epic').map((type) => type.name);
}

/** What the epics depend on, for the dependencies of `useRemote`. */
export function epicTypesKey(project: Project): string {
  return epicTypes(project).join('\n');
}

/** The project's epics by key, without the done ones if only the open are wanted. */
export async function loadEpics(project: Project, { open = false }: { open?: boolean } = {}): Promise<IssueRow[]> {
  // A query value in quotes escapes them, and the backslash, as JSON does.
  const names = epicTypes(project).map((name) => JSON.stringify(name));

  if (names.length === 0) {
    return [];
  }

  const query = `project = ${project.key} AND type in (${names.join(', ')})${open ? ' AND category != done' : ''} ORDER BY key`;
  const found = await api.get<{ issues: IssueRow[] }>(`/api/search?limit=200&q=${encodeURIComponent(query)}`);

  return found.issues;
}
