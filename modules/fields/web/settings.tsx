import { useState } from 'react';

import { api } from '@/api.ts';
import type { CustomField } from '@/bindings/CustomField.ts';
import type { CustomFieldOption } from '@/bindings/CustomFieldOption.ts';
import type { CustomFieldType } from '@/bindings/CustomFieldType.ts';
import type { Project } from '@/bindings/Project.ts';
import { AskButton, Button, ErrorNote, Field, InlineEdit, Picker, SettingsCard, SkeletonForm, attempt, useBusy } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { useRemote } from '@/session.tsx';

import { moved, readOptions } from './values.ts';

const TYPES: Record<CustomFieldType, string> = { text: 'Text', number: 'Number', date: 'Date', select: 'List of options' };
/** As many characters as the server takes in the name of a field or of an option. */
const NAME_LENGTH = 60;

/** Runs a change of the fields; the answer is whether the server took it. */
type Change = (work: () => Promise<CustomField[]>) => Promise<boolean>;
type OptionInput = { id?: number; name: string; archived?: boolean };

/** The tab of a project's settings: whoever sees the project reads it, its administrators change it. */
export function FieldSettings({ project }: { project: Project }) {
  const fields = useRemote(
    () => api.get<CustomField[]>(`/api/m/fields/projects/${project.key}/fields`),
    [project.key],
    (event) => event.projectId === project.id && event.kind === 'project.updated',
  );

  if (!fields.data) {
    return fields.error ? <ErrorNote message={fields.error} /> : <SkeletonForm fields={3} />;
  }

  // The server answers with all the fields. What it refuses may be about a list that is not up to date.
  const change: Change = async (work) => {
    const next = await attempt(work);

    if (next) {
      fields.set(next);
    } else {
      void fields.reload();
    }

    return next !== undefined;
  };

  return <FieldCards project={project} fields={fields.data} change={change} />;
}

export function FieldCards({ project, fields, change }: { project: Project; fields: CustomField[]; change: Change }) {
  const base = `/api/m/fields/projects/${project.key}`;
  const admin = project.role === 'admin';
  const inUse = fields.filter((field) => !field.archived);
  const archived = fields.filter((field) => field.archived);
  const patch = (field: CustomField, body: { name?: string; archived?: boolean; options?: OptionInput[] }) => change(() => api.patch(`${base}/fields/${field.id}`, body));
  const move = (field: CustomField, step: -1 | 1) => change(() => api.put(`${base}/order`, moved(fields, field.id, step).map(({ id }) => id)));

  // The cards are not put straight into the fieldset: when one comes in there while a form in another
  // changes, Chromium 159 shows that other card empty (seen when a list of options is added).
  return (
    <fieldset disabled={!admin}>
      <div className="settings-body">
        <SettingsCard title={t('Custom fields')} lead={t('What the issues of this project have besides the built-in fields. Values are set on the page of an issue, in the form for a new one or for many issues at once, and searched by the key.')}>
          <table className="table table-plain settings-rows">
            {inUse.length > 0 && <FieldsHead />}
            <tbody>
              {inUse.map((field, index) => (
                <tr key={field.id}>
                  <td>
                    <InlineEdit value={field.name} onSave={(name) => void patch(field, { name })} />
                  </td>
                  <FieldCells field={field} />
                  <td className="cell-actions">
                    <Button size="sm" variant="ghost" icon="chevronUp" disabled={index === 0} aria-label={t('Move up')} onClick={() => void move(field, -1)} />
                    <Button size="sm" variant="ghost" icon="chevronDown" disabled={index === inUse.length - 1} aria-label={t('Move down')} onClick={() => void move(field, 1)} />
                    <AskButton
                      size="sm"
                      variant="ghost"
                      icon="folder"
                      aria-label={t('Archive')}
                      title={t('Archive')}
                      question={{ title: t('Archive “{name}”?', { name: field.name }), body: t('The field disappears from issues and from searches. Its values are kept, and are back once you restore it.'), confirm: t('Archive') }}
                      onConfirm={async () => void (await patch(field, { archived: true }))}
                    />
                  </td>
                </tr>
              ))}
              {inUse.length === 0 && (
                <tr>
                  <td className="muted">{t('No custom fields yet.')}</td>
                </tr>
              )}
            </tbody>
          </table>
          {admin && <NewField onAdd={(body) => change(() => api.post(`${base}/fields`, body))} />}
        </SettingsCard>

        {inUse.map((field) => field.type === 'select' && <OptionsCard key={field.id} field={field} onSave={(options) => patch(field, { options })} />)}

        {archived.length > 0 && (
          <SettingsCard title={t('Archived fields')} lead={t('Hidden on issues and in searches, with their values kept.')}>
            <table className="table table-plain settings-rows">
              <FieldsHead />
              <tbody>
                {archived.map((field) => (
                  <tr key={field.id}>
                    <td>{field.name}</td>
                    <FieldCells field={field} />
                    <td className="cell-actions">
                      <Button size="sm" onClick={() => void patch(field, { archived: false })}>
                        {t('Restore')}
                      </Button>
                      <AskButton
                        size="sm"
                        variant="ghost"
                        icon="trash"
                        aria-label={t('Delete')}
                        question={{
                          title: t('Delete “{name}”?', { name: field.name }),
                          body: t('The field is removed for good, together with its values. Issues that lose a value: {count}.', { count: field.issues }),
                          confirm: t('Delete'),
                        }}
                        onConfirm={async () => void (await change(() => api.del(`${base}/fields/${field.id}`)))}
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </SettingsCard>
        )}
      </div>
    </fieldset>
  );
}

function FieldsHead() {
  return (
    <thead>
      <tr>
        <th>{t('Name')}</th>
        <th>{t('Key')}</th>
        <th>{t('Type')}</th>
        <th>{t('Issues with a value')}</th>
        <th />
      </tr>
    </thead>
  );
}

/** What a row says of a field between its name and its buttons. */
function FieldCells({ field }: { field: CustomField }) {
  return (
    <>
      <td data-label={t('Key')}>
        <code>cf.{field.key}</code>
      </td>
      <td data-label={t('Type')}>{t(TYPES[field.type])}</td>
      <td data-label={t('Issues with a value')}>{field.issues}</td>
    </>
  );
}

function NewField({ onAdd }: { onAdd: (body: { name: string; type: CustomFieldType; key?: string; options?: OptionInput[] }) => Promise<boolean> }) {
  const [name, setName] = useState('');
  const [key, setKey] = useState('');
  const [type, setType] = useState<CustomFieldType>('text');
  const [options, setOptions] = useState('');
  const [busy, run] = useBusy();

  async function add(): Promise<void> {
    if (await onAdd({ name, type, key: key.trim() || undefined, options: type === 'select' ? readOptions(options) : undefined })) {
      setName('');
      setKey('');
      setOptions('');
    }
  }

  return (
    <form
      className="form fields-new"
      onSubmit={(event) => {
        event.preventDefault();
        void run(add);
      }}
    >
      <h3 className="settings-subhead">{t('New field')}</h3>
      <div className="form-row">
        <Field label={t('Name')}>
          <input className="input" maxLength={NAME_LENGTH} value={name} onChange={(event) => setName(event.target.value)} />
        </Field>
        <Field label={t('Type')}>
          <Picker value={type} options={(Object.keys(TYPES) as CustomFieldType[]).map((value) => ({ value, label: t(TYPES[value]) }))} onChange={setType} />
        </Field>
        <Field label={t('Key (optional)')}>
          <input className="input" autoCapitalize="none" spellCheck={false} value={key} onChange={(event) => setKey(event.target.value)} />
        </Field>
      </div>
      {type === 'select' && (
        <Field label={t('Options, one in each line')}>
          <textarea className="input" rows={4} value={options} onChange={(event) => setOptions(event.target.value)} />
        </Field>
      )}
      <p className="field-hint">{t('Without a key, one is made from the name. The type and the key cannot be changed later.')}</p>
      <div>
        <Button type="submit" icon="plus" disabled={busy || !name.trim()}>
          {t('Add')}
        </Button>
      </div>
    </form>
  );
}

/** What a field of the type select can be set to. The server takes the whole list at once. */
function OptionsCard({ field, onSave }: { field: CustomField; onSave: (options: OptionInput[]) => Promise<boolean> }) {
  const [name, setName] = useState('');
  const [busy, run] = useBusy();
  const inUse = field.options.filter((option) => !option.archived);
  const save = (options: (CustomFieldOption | OptionInput)[]) => onSave(options.map(({ id, name, archived }) => ({ id, name, archived })));
  const change = (option: CustomFieldOption, changes: Partial<CustomFieldOption>) => save(field.options.map((one) => (one === option ? { ...one, ...changes } : one)));

  return (
    <SettingsCard title={t('Options of “{name}”', { name: field.name })} lead={t('Offered in this order. An option that issues have can only be archived: they keep it, and it is no longer offered.')}>
      <table className="table table-plain settings-rows">
        {field.options.length > 0 && (
          <thead>
            <tr>
              <th>{t('Option')}</th>
              <th>{t('Issues that have it')}</th>
              <th />
            </tr>
          </thead>
        )}
        <tbody>
          {[...inUse, ...field.options.filter((option) => option.archived)].map((option, index) => (
            <tr key={option.id}>
              <td>
                {option.archived ? (
                  <>
                    {option.name} <span className="tag tag-neutral">{t('Archived')}</span>
                  </>
                ) : (
                  <InlineEdit value={option.name} onSave={(next) => void change(option, { name: next })} />
                )}
              </td>
              <td data-label={t('Issues that have it')}>{option.issues}</td>
              <td className="cell-actions">
                {option.archived ? (
                  <Button size="sm" onClick={() => void change(option, { archived: false })}>
                    {t('Restore')}
                  </Button>
                ) : (
                  <>
                    <Button size="sm" variant="ghost" icon="chevronUp" disabled={index === 0} aria-label={t('Move up')} onClick={() => void save(moved(field.options, option.id, -1))} />
                    <Button size="sm" variant="ghost" icon="chevronDown" disabled={index === inUse.length - 1} aria-label={t('Move down')} onClick={() => void save(moved(field.options, option.id, 1))} />
                  </>
                )}
                {option.issues === 0 ? (
                  <AskButton
                    size="sm"
                    variant="ghost"
                    icon="trash"
                    aria-label={t('Delete')}
                    question={{ title: t('Delete “{name}”?', { name: option.name }), body: t('No issue has this option.'), confirm: t('Delete') }}
                    onConfirm={async () => void (await save(field.options.filter((one) => one !== option)))}
                  />
                ) : (
                  !option.archived && (
                    <AskButton
                      size="sm"
                      variant="ghost"
                      icon="folder"
                      aria-label={t('Archive')}
                      title={t('Archive')}
                      question={{ title: t('Archive “{name}”?', { name: option.name }), body: t('It is no longer offered. The issues that have it keep it.'), confirm: t('Archive') }}
                      onConfirm={async () => void (await change(option, { archived: true }))}
                    />
                  )
                )}
              </td>
            </tr>
          ))}
          {field.options.length === 0 && (
            <tr>
              <td className="muted">{t('No options yet.')}</td>
            </tr>
          )}
        </tbody>
      </table>
      <form
        className="inline-form"
        onSubmit={(event) => {
          event.preventDefault();
          void run(async () => {
            if (await save([...field.options, { name }])) {
              setName('');
            }
          });
        }}
      >
        <input className="input" maxLength={NAME_LENGTH} placeholder={t('New option')} aria-label={t('New option')} value={name} onChange={(event) => setName(event.target.value)} />
        <Button type="submit" icon="plus" disabled={busy || !name.trim()}>
          {t('Add')}
        </Button>
      </form>
    </SettingsCard>
  );
}
