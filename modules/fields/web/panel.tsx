import { Fragment, useEffect, useId, useRef, useState, type InputHTMLAttributes } from 'react';

import { api } from '@/api.ts';
import type { CustomFieldValue } from '@/bindings/CustomFieldValue.ts';
import type { Issue } from '@/bindings/Issue.ts';
import { canEdit } from '@/components/issue-bits.tsx';
import { Picker, attempt } from '@/components/ui.tsx';
import { useEscape } from '@/components/ui/use-escape.ts';
import { formatDate, t } from '@/i18n/index.ts';
import { useSession } from '@/session.tsx';

import { readNumber, readText, valueToSave, type Draft } from './values.ts';

type Value = CustomFieldValue['value'];

/** The project's own fields on an issue. Whoever may edit the issue sets them here, one at a time. */
export function IssuePanel({ issue, reload }: { issue: Issue; reload: () => void }) {
  const { boot } = useSession();
  const fields = issue.panels.fields as CustomFieldValue[] | undefined;

  if (!fields) {
    return null;
  }

  const project = boot.projects.find((candidate) => candidate.id === issue.projectId);
  const editable = project !== undefined && !project.archived && canEdit(project);

  async function save(key: string, value: Value): Promise<boolean> {
    const saved = await attempt(() => api.patch<Issue>(`/api/issues/${issue.key}`, { ext: { fields: { [key]: value } } }));
    reload();

    return saved !== undefined;
  }

  return (
    <section className="issue-section">
      <div className="section-head">
        <h3>{t('Custom fields')}</h3>
      </div>
      <dl className="fields fields-values">
        {fields.map((field) => (
          <Fragment key={field.key}>
            <dt>{field.name}</dt>
            <dd>{editable ? <ValueInput field={field} onSave={(value) => save(field.key, value)} /> : <ValueText field={field} />}</dd>
          </Fragment>
        ))}
      </dl>
    </section>
  );
}

function ValueText({ field: { type, value } }: { field: CustomFieldValue }) {
  if (value === null) {
    return <span className="muted">–</span>;
  }

  return <span className="fields-text">{type === 'date' ? formatDate(String(value)) : value}</span>;
}

function ValueInput({ field, onSave }: { field: CustomFieldValue; onSave: (value: Value) => Promise<boolean> }) {
  const { name, type, value, options } = field;

  if (type === 'select') {
    const chosen = value === null ? null : String(value);

    return (
      <Picker<string | null>
        value={chosen}
        options={[{ value: null, label: t('None') }, ...options.map((option) => ({ value: option, label: option }))]}
        // An option archived since it was set is not on offer, and stays until another is chosen.
        display={chosen ?? undefined}
        onChange={(next) => void onSave(next)}
        variant="inline"
        label={`${name}: ${chosen ?? t('None')}`}
      />
    );
  }

  if (type === 'number') {
    return <TypedInput value={value as number | null} read={readNumber} onSave={onSave} aria-label={name} className="input-number" inputMode="decimal" placeholder="–" />;
  }

  if (type === 'date') {
    return <TypedInput value={value as string | null} read={readText} onSave={onSave} aria-label={name} className="fields-date" type="date" />;
  }

  return <TypedInput value={value as string | null} read={readText} onSave={onSave} aria-label={name} className="fields-line" maxLength={255} placeholder="–" />;
}

type TypedInputProps<T> = Pick<InputHTMLAttributes<HTMLInputElement>, 'aria-label' | 'className' | 'inputMode' | 'maxLength' | 'placeholder' | 'type'> & {
  value: T | null;
  /** The value of a text: null for none, undefined when it cannot be one. */
  read: (typed: string) => T | null | undefined;
  /** The answer is whether the server took it. */
  onSave: (value: T | null) => Promise<boolean>;
};

/**
 * An input that saves when it is left, or with Enter; Escape takes back what was typed. The text stays
 * until the issue comes back with the value. One the server refused is there for another try, and says so.
 */
function TypedInput<T extends string | number>({ value, read, onSave, className, ...input }: TypedInputProps<T>) {
  const [draft, setDraft] = useState<Draft<T> | null>(null);
  const [typing, setTyping] = useState(false);
  const [refused, setRefused] = useState(false);
  const byKeys = useRef(false);
  const hint = useId();
  const shown = value === null ? '' : String(value);
  const unreadable = draft !== null && read(draft.text) === undefined;
  const wrong = !typing && draft !== null && (unreadable || refused);

  // Also where the issue is open over a board, which Escape would close with the text in it.
  useEscape(() => setDraft(null), typing && draft !== null, false);

  // The value arrived, saved from here or elsewhere. What is still being typed stays.
  useEffect(() => {
    if (!typing || draft?.text === shown) {
      setDraft(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shown]);

  async function save(typed: Draft<T>): Promise<void> {
    const next = valueToSave(typed, value, read);

    if (next !== undefined) {
      setRefused(false);
      setRefused(!(await onSave(next)));
    } else if (read(typed.text) !== undefined) {
      setDraft(null);
    }
  }

  return (
    <>
      <input
        {...input}
        className={['input input-inline', className ?? '', wrong ? 'input-error' : ''].filter(Boolean).join(' ')}
        aria-invalid={wrong || undefined}
        aria-describedby={wrong ? hint : undefined}
        value={draft?.text ?? shown}
        onFocus={() => setTyping(true)}
        onPointerDown={() => (byKeys.current = false)}
        onKeyDown={(event) => {
          byKeys.current = true;

          if (event.key === 'Enter') {
            event.currentTarget.blur();
          }
        }}
        onChange={(event) => {
          const typed = { text: event.target.value, from: draft ? draft.from : value };
          setDraft(typed);

          // A day picked in the calendar is whole. One typed goes through others on its way: the year 2026
          // through 2, 20 and 202.
          if (input.type === 'date' && !byKeys.current) {
            void save(typed);
          }
        }}
        onBlur={(event) => {
          setTyping(false);

          if (event.target.validity.badInput) {
            // A date with a part missing reads as none: that is no wish to take it off.
            setDraft(null);
          } else if (draft) {
            void save(draft);
          }
        }}
      />
      {wrong && (
        <span className="field-hint" id={hint}>
          {unreadable ? t('This is not a number.') : t('This was not saved.')}
        </span>
      )}
    </>
  );
}
