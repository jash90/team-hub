// The type the Create issue dialog starts on. Kept free of runtime imports (no i18n, no React) so
// that `node --test` can load it directly; the dialog is in `create-issue.tsx`.
import type { IssueType } from '../bindings/IssueType.ts';

/** The names of the Task type in both languages a template writes it in (`TASK_TYPE` in `hub-core`). */
const TASK_NAMES = ['Task', 'Zadanie'];

/**
 * The type the server gives an issue created without one: under a parent, the first subtask type;
 * otherwise the project's Task, whatever its language. Failing that, the first standard type.
 */
export function defaultTypeId(types: IssueType[], underParent: boolean): number | null {
  const preferred = types.find((type) => (underParent ? type.level === 'subtask' : type.level === 'standard' && TASK_NAMES.includes(type.name)));

  return (preferred ?? types.find((type) => type.level === 'standard'))?.id ?? null;
}
