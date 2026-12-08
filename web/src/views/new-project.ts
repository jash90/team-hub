// What the New project dialog sends and where it goes afterwards. Kept free of runtime imports
// (no i18n, no React) so that `node --test` can load it directly; the dialog is in `projects.tsx`.
import type { BoardMode } from '../bindings/BoardMode.ts';

export type NewProjectForm = { name: string; key: string; description: string; boardMode: string; isPrivate: boolean };

/**
 * The body of `POST /api/projects`. A template comes with the language its samples are written
 * in, and decides the board mode itself; an empty project sends neither.
 */
export function newProjectBody(form: NewProjectForm, templateId: string | null, language: string): Record<string, unknown> {
  return templateId ? { ...form, template: templateId, language } : { ...form };
}

/** Where a new project opens: a scrum team plans in the backlog, a kanban team works on the board. */
export function newProjectPath(project: { key: string; boardMode: BoardMode }): string {
  return `/p/${project.key}/${project.boardMode === 'scrum' ? 'backlog' : 'board'}`;
}
