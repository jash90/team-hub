import { api } from '@/api.ts';
import type { CustomField } from '@/bindings/CustomField.ts';
import { Button, ErrorNote, Field } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import type { IssueInputsProps } from '@/modules.ts';
import { useRemote } from '@/session.tsx';

import { ValueInput } from './panel.tsx';
import { withValue, type Value, type Values } from './values.ts';

/** The project's own fields in the form for a new issue and in the bulk edit. Nothing where it has none. */
export function IssueInputs({ projectKey, ...form }: IssueInputsProps) {
  const fields = useRemote(() => api.get<CustomField[]>(`/api/m/fields/projects/${projectKey}/fields`), [projectKey]);

  return fields.error ? <ErrorNote message={fields.error} /> : <FieldInputs {...form} fields={fields.data ?? []} />;
}

/** An input for each field in use. The bulk edit leaves a field as it is until somebody asks to change it. */
export function FieldInputs({ fields, value, onChange, bulk }: Omit<IssueInputsProps, 'projectKey'> & { fields: CustomField[] }) {
  const values = value as Values | undefined;
  const offered = fields.filter((field) => !field.archived);

  if (offered.length === 0) {
    return null;
  }

  return (
    <div className="fields-form">
      {offered.map(({ key, name, type, options }) => {
        const set = (next: Value | undefined): void => onChange(withValue(values, key, next, bulk));
        const field = { key, name, type, value: values?.[key] ?? null, options: options.filter((option) => !option.archived).map((option) => option.name) };

        return (
          <Field key={key} label={name}>
            {!bulk ? (
              <ValueInput form field={field} onSave={set} />
            ) : values?.[key] === undefined ? (
              <Button onClick={() => set(null)}>{t('Change…')}</Button>
            ) : (
              <span className="inline-form">
                <ValueInput form field={field} onSave={set} autoFocus />
                <Button variant="ghost" onClick={() => set(undefined)}>
                  {t('Leave as is')}
                </Button>
                {field.value === null && <span className="muted">{t('Empty removes the value.')}</span>}
              </span>
            )}
          </Field>
        );
      })}
    </div>
  );
}
