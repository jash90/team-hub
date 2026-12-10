// A `choice` field of a task kind's form (`docs/schedule.md`): one of the options the kind's module
// lists for the project, such as one of its scenarios or test accounts, asked for when the form
// opens. What the server says about the field is in English and translated; the options are the
// project's own names, shown as they are.

import type { TaskField } from '../../bindings/TaskField.ts';
import type { TaskOption } from '../../bindings/TaskOption.ts';
import { t } from '../../i18n/index.ts';
import { translateServer } from '../../i18n/server.ts';

/** Where the options of field `field` of kind `kind` in project `projectKey` are read. */
export function taskOptionsPath(projectKey: string, kind: string, field: string): string {
  return `/api/projects/${encodeURIComponent(projectKey)}/task-kinds/${encodeURIComponent(kind)}/fields/${encodeURIComponent(field)}/options`;
}

/** The project's options as the form lists them: the empty value is never one of them. */
function listed(options: TaskOption[]): { value: string; label: string }[] {
  return options.filter((option) => option.value !== '').map((option) => ({ value: option.value, label: option.label }));
}

/**
 * What the field offers: the empty choice first unless the field is required (named as the
 * server names it, else “None”), then the project's options. A saved value that is no longer
 * among them (a scenario deleted since) stays visible as such, so the form does not show
 * another one as picked; while the options are still read (`undefined`), it is not called gone.
 */
export function choiceOptions(field: Pick<TaskField, 'required' | 'emptyLabel'>, options: TaskOption[] | undefined, value: string): { value: string; label: string }[] {
  const known = listed(options ?? []);
  const empty = field.required ? [] : [{ value: '', label: field.emptyLabel ? translateServer(field.emptyLabel) : t('None') }];
  const gone = options !== undefined && value !== '' && !known.some((option) => option.value === value) ? [{ value, label: t('No longer available') }] : [];

  return [...empty, ...gone, ...known];
}

/**
 * What the field says in place of its hint once the options are read and the project has none
 * of them: where they are made, as the server puts it. Null while they are read, when there are
 * some, or when the field says nothing of the kind.
 */
export function choiceEmptyHint(field: Pick<TaskField, 'emptyHint'>, options: TaskOption[] | undefined): string | null {
  return options !== undefined && listed(options).length === 0 && field.emptyHint ? translateServer(field.emptyHint) : null;
}
