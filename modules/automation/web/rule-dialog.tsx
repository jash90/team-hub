import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';

import { ApiError, api } from '@/api.ts';
import type { AutomationField } from '@/bindings/AutomationField.ts';
import type { AutomationRule } from '@/bindings/AutomationRule.ts';
import type { AutomationTrigger } from '@/bindings/AutomationTrigger.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { PRIORITIES } from '@/components/issue-bits.tsx';
import { QueryInput } from '@/components/query-input.tsx';
import { Button, Dialog, Field, personName, useBusy } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { useSession } from '@/session.tsx';

import { FIELDS, TRIGGERS, draftOf, inputOf, type Draft } from './rule.ts';

/** What the server refused, and the part of the rule it is about (the code of its answer). */
export type Refusal = { code: string; message: string };

const PROBLEM = 'automation-problem';
const BULK_MOVES = 'automation-bulk-moves';

type RuleDialogProps = {
  project: Project;
  /** The rule to change; null for a new one. */
  rule: AutomationRule | null;
  onClose: () => void;
  onSaved: () => Promise<void>;
};

export function RuleDialog({ project, rule, onClose, onSaved }: RuleDialogProps) {
  const [draft, setDraft] = useState<Draft>(() => draftOf(rule));
  const [refusal, setRefusal] = useState<Refusal | null>(null);
  const [busy, run] = useBusy();
  const form = useRef<HTMLFormElement>(null);

  // Whoever saves with the keyboard is taken to what has to be put right.
  useEffect(() => {
    if (refusal) {
      form.current?.querySelector<HTMLElement>(`[data-part="${refusal.code}"] :is(input, select, textarea)`)?.focus();
      document.getElementById(PROBLEM)?.scrollIntoView({ block: 'nearest' });
    }
  }, [refusal]);

  function submit(event: FormEvent): void {
    event.preventDefault();
    setRefusal(null);

    void run(async () => {
      try {
        if (rule) {
          await api.patch(`/api/m/automation/rules/${rule.id}`, inputOf(draft));
        } else {
          await api.post(`/api/m/automation/projects/${project.key}/rules`, inputOf(draft));
        }
      } catch (error) {
        if (error instanceof ApiError && error.code.startsWith('rule_')) {
          setRefusal({ code: error.code, message: error.message });

          return;
        }

        throw error;
      }

      await onSaved();
      onClose();
    });
  }

  return (
    <Dialog
      title={rule ? t('Edit rule') : t('New rule')}
      onClose={onClose}
      wide
      footer={
        <>
          <span className="muted dialog-foot-left">{t('The rule will act with your permissions.')}</span>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="automation-form" disabled={busy}>
            {t('Save')}
          </Button>
        </>
      }
    >
      <form id="automation-form" className="form" ref={form} onSubmit={submit}>
        <RuleFields
          project={project}
          draft={draft}
          refusal={refusal}
          onChange={(changes) => {
            setDraft((current) => ({ ...current, ...changes }));
            setRefusal(null);
          }}
        />
      </form>
    </Dialog>
  );
}

type RuleFieldsProps = { project: Project; draft: Draft; refusal: Refusal | null; onChange: (changes: Partial<Draft>) => void };

/** The form of a rule: what it waits for, which issues it is for, and what it does to them. */
export function RuleFields({ project, draft, refusal, onChange }: RuleFieldsProps) {
  const { boot, userById } = useSession();
  const same = t('Leave as is');
  const part = (code: string) => ({ code, refusal });
  const input = (code: string) => (refusal?.code === code ? { className: 'input input-error', 'aria-invalid': true, 'aria-describedby': PROBLEM } : { className: 'input' });
  const statuses = project.statuses.map((status) => ({ value: status.id, label: status.name }));
  // Somebody who has left is offered to nobody, but the rule that names them still shows it.
  const chosen = typeof draft.assignee === 'number' ? userById(draft.assignee) : undefined;
  const people = [...boot.users.filter((user) => user.active || user.id === chosen?.id), ...(chosen && !boot.users.includes(chosen) ? [chosen] : [])];
  const assignees: { value: NonNullable<Draft['assignee']>; label: string }[] = [
    { value: 'reporter', label: t('The reporter') },
    { value: 'nobody', label: t('Unassigned') },
    ...people.map((user) => ({ value: user.id, label: personName(user) })),
  ];

  return (
    <>
      <Part {...part('rule_name')}>
        <Field label={t('Name')}>
          <input {...input('rule_name')} maxLength={100} value={draft.name} placeholder={t('Bugs get high priority')} onChange={(event) => onChange({ name: event.target.value })} />
        </Field>
      </Part>

      <div className="form-row">
        <Field label={t('When')}>
          <select className="input" value={draft.trigger} onChange={(event) => onChange({ trigger: event.target.value as AutomationTrigger['kind'] })}>
            {Object.entries(TRIGGERS).map(([kind, label]) => (
              <option key={kind} value={kind}>
                {t(label)}
              </option>
            ))}
          </select>
        </Field>
        {draft.trigger === 'statusChanged' && (
          <Part {...part('rule_trigger')}>
            <Field label={t('To the status')}>
              <Choice {...input('rule_trigger')} value={draft.to} none={t('Any status')} options={statuses} onChange={(to) => onChange({ to })} />
            </Field>
          </Part>
        )}
      </div>
      {draft.trigger === 'fieldChanged' && (
        <Part {...part('rule_trigger')}>
          <FieldChoice chosen={draft.fields} onChange={(fields) => onChange({ fields })} describedBy={refusal?.code === 'rule_trigger' ? PROBLEM : undefined} />
        </Part>
      )}

      <Part code="rule_condition" refusal={null}>
        <Field label={t('Only if the issue meets this query')} hint={t('Leave it empty for every issue.')}>
          <QueryInput value={draft.condition} onChange={(condition) => onChange({ condition })} placeholder="type = Bug AND priority = Highest" refusal={refusal?.code === 'rule_condition' ? refusal.message : null} />
        </Field>
      </Part>

      <Part {...part('rule_actions')} label={t('Then change the issue')}>
        <span className="field-label">{t('Then change the issue')}</span>
        <div className="automation-actions">
          <Part {...part('rule_status')}>
            <Field label={t('Status')}>
              <Choice {...input('rule_status')} value={draft.statusId} none={same} options={statuses} onChange={(statusId) => onChange({ statusId })} />
            </Field>
          </Part>
          <Part {...part('rule_assignee')}>
            <Field label={t('Assignee')}>
              <Choice {...input('rule_assignee')} value={draft.assignee} none={same} options={assignees} onChange={(assignee) => onChange({ assignee })} />
            </Field>
          </Part>
          <Part {...part('rule_priority')}>
            <Field label={t('Priority')}>
              <Choice
                {...input('rule_priority')}
                value={draft.priority}
                none={same}
                options={PRIORITIES.map((priority) => ({ value: priority.value, label: t(priority.name) }))}
                onChange={(priority) => onChange({ priority })}
              />
            </Field>
          </Part>
          <Part {...part('rule_add_labels')}>
            <Field label={t('Add labels')} hint={t('Separated by commas; labels already there stay.')}>
              <input {...input('rule_add_labels')} list="automation-labels" value={draft.addLabels} onChange={(event) => onChange({ addLabels: event.target.value })} />
            </Field>
          </Part>
          <Part {...part('rule_remove_labels')}>
            <Field label={t('Remove labels')}>
              <input {...input('rule_remove_labels')} list="automation-labels" value={draft.removeLabels} onChange={(event) => onChange({ removeLabels: event.target.value })} />
            </Field>
          </Part>
          <datalist id="automation-labels">
            {project.labels.map((label) => (
              <option key={label} value={label} />
            ))}
          </datalist>
        </div>
        <label className="check"><input type="checkbox" checked={draft.webhook} onChange={(event) => onChange({ webhook: event.target.checked })} />
          {t('Send issue key, status and priority to the approved project endpoint')}
        </label>
        <Part {...part('rule_comment')}>
          <Field label={t('Add a comment')}>
            <textarea {...input('rule_comment')} rows={3} value={draft.comment} onChange={(event) => onChange({ comment: event.target.value })} />
          </Field>
        </Part>
      </Part>

      <p className="note">
        <Icon name="info" />
        <span>{t('When many issues change at once, the rule acts on each of them: people may get a notification and an e-mail for every one.')}</span>
      </p>
    </>
  );
}

/** Part of the form with what the server said against it. One of several fields has a `label` of its own. */
function Part({ code, refusal, label, children }: { code: string; refusal: Refusal | null; label?: string; children: ReactNode }) {
  const problem = refusal?.code === code ? refusal.message : null;

  return (
    <div className="automation-part" data-part={code} role={label && 'group'} aria-label={label}>
      {children}
      {problem && (
        <p id={PROBLEM} className="field-hint task-field-problem" role="alert">
          {problem}
        </p>
      )}
    </div>
  );
}

type ChoiceProps<T> = { className: string; value: T | null; none: string; options: { value: T; label: string }[]; onChange: (value: T | null) => void };

/** One of `options` or none. A list of the browser's own: the keyboard and a phone know their way in it. */
function Choice<T extends string | number>({ value, none, options, onChange, ...input }: ChoiceProps<T>) {
  const gone = value !== null && !options.some((option) => option.value === value);

  return (
    <select {...input} value={value ?? ''} onChange={(event) => onChange(options.find((option) => String(option.value) === event.target.value)?.value ?? null)}>
      <option value="">{none}</option>
      {gone && <option value={value}>?</option>}
      {options.map((option) => (
        <option key={option.value} value={option.value}>
          {option.label}
        </option>
      ))}
    </select>
  );
}

function FieldChoice({ chosen, onChange, describedBy }: { chosen: AutomationField[]; onChange: (fields: AutomationField[]) => void; describedBy?: string }) {
  return (
    <div role="group" aria-label={t('Fields')} aria-describedby={describedBy}>
      <div className="automation-fields">
        {(Object.entries(FIELDS) as [AutomationField, string][]).map(([field, label]) => (
          <label key={field} className="check">
            <input
              type="checkbox"
              checked={chosen.includes(field)}
              aria-describedby={field === 'sprint' || field === 'version' ? BULK_MOVES : undefined}
              onChange={(event) => onChange(event.target.checked ? [...chosen, field] : chosen.filter((other) => other !== field))}
            />
            <span>{t(label)}</span>
          </label>
        ))}
      </div>
      <p id={BULK_MOVES} className="field-hint">
        {t('Sprint and Fix version: the rule does not see the moves TeamHub makes itself, when a sprint is closed or deleted, a version is released with open issues, or subtasks follow their parent.')}
      </p>
    </div>
  );
}
