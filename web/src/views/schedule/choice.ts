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

/**
 * What the field offers: the empty choice first unless the field is required (named as the
 * server names it, else “None”), then the project's options. A saved value that is no longer
 * among them (a scenario deleted since) stays visible as such, so the form does not show
 * another one as picked.
 */
export function choiceOptions(field: Pick<TaskField, 'required' | 'emptyLabel'>, options: TaskOption[], value: string): { value: string; label: string }[] {
  const listed = options.filter((option) => option.value !== '').map((option) => ({ value: option.value, label: option.label }));
  const empty = field.required ? [] : [{ value: '', label: field.emptyLabel ? translateServer(field.emptyLabel) : t('None') }];
  const gone = value !== '' && !listed.some((option) => option.value === value) ? [{ value, label: t('No longer available') }] : [];

  return [...empty, ...gone, ...listed];
}
