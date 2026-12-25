import { Fragment, useEffect, useId, useRef, useState, type InputHTMLAttributes } from 'react';

import { api } from '@/api.ts';
import type { CustomFieldType } from '@/bindings/CustomFieldType.ts';
import type { CustomFieldValue } from '@/bindings/CustomFieldValue.ts';
import type { Issue } from '@/bindings/Issue.ts';
import { canEdit } from '@/components/issue-bits.tsx';
import { Picker, attempt } from '@/components/ui.tsx';
import { useEscape } from '@/components/ui/use-escape.ts';
import { formatDate, t } from '@/i18n/index.ts';
import { useSession } from '@/session.tsx';

import { readNumber, readText, valueToSave, type Draft, type Value } from './values.ts';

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

type TypedType = Exclude<CustomFieldType, 'select'>;

/** How a typed value is read, null for none and undefined when it cannot be one, and what its input is like. */
const TYPED: Record<TypedType, { read: (typed: string) => Value | undefined; input: InputHTMLAttributes<HTMLInputElement>; inline: string }> = {
  text: { read: readText, input: { maxLength: 255 }, inline: 'fields-line' },
  number: { read: readNumber, input: { inputMode: 'decimal' }, inline: 'input-number' },
  date: { read: readText, input: { type: 'date' }, inline: 'fields-date' },
};

/** Takes a new value. The answer, where the value is saved at once, is whether the server took it. */
type OnSave = (value: Value) => void | Promise<boolean>;

/** The input for a field: on the page of an issue one that saves by itself, in a form (`form`) one that hands on every change. */
export function ValueInput({ field, onSave, form = false, autoFocus }: { field: CustomFieldValue; onSave: OnSave; form?: boolean; autoFocus?: boolean }) {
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
        variant={form ? 'field' : 'inline'}
        label={`${name}: ${chosen ?? t('None')}`}
      />
    );
  }

  return form ? <FormInput name={name} type={type} value={value} onSave={onSave} autoFocus={autoFocus} /> : <TypedInput name={name} type={type} value={value} onSave={onSave} />;
}

/** An input with what is wrong with its text said under it. */
function MarkedInput({ wrong, className, ...input }: InputHTMLAttributes<HTMLInputElement> & { wrong: string | false }) {
  const hint = useId();

  return (
    <>
      <input
        {...input}
        className={['input', className ?? '', wrong ? 'input-error' : ''].filter(Boolean).join(' ')}
        aria-invalid={wrong ? true : undefined}
        aria-describedby={wrong ? hint : undefined}
      />
      {wrong && (
        <span className="field-hint" id={hint}>
          {wrong}
        </span>
      )}
    </>
  );
}

type TypedProps = { name: string; type: TypedType; value: Value; onSave: OnSave };

/**
 * An input that hands on what is typed as it is typed. What cannot be read goes along as it is: the
 * server refuses it by the name of the field, and the text is there to correct.
 */
function FormInput({ name, type, value, onSave, autoFocus }: TypedProps & { autoFocus?: boolean }) {
  const { read, input } = TYPED[type];
  const [typed, setTyped] = useState<string | null>(null);
  const shown = value === null ? '' : String(value);

  return (
    <MarkedInput
      aria-label={name}
      {...input}
      autoFocus={autoFocus}
      wrong={typed === null && read(shown) === undefined && t('This is not a number.')}
      value={typed ?? shown}
      onChange={(event) => {
        const text = event.target.value;
        const next = read(text);
        setTyped(text);
        void onSave(next === undefined ? text : next);
      }}
      onBlur={() => setTyped(null)}
    />
  );
}

/**
 * An input that saves when it is left, or with Enter; Escape takes back what was typed. The text stays
 * until the issue comes back with the value. One the server refused is there for another try, and says so.
 */
function TypedInput({ name, type, value, onSave }: TypedProps) {
  const { read, input, inline } = TYPED[type];
  const [draft, setDraft] = useState<Draft<Value> | null>(null);
  const [typing, setTyping] = useState(false);
  const [refused, setRefused] = useState(false);
  const byKeys = useRef(false);
  const shown = value === null ? '' : String(value);
  const unreadable = draft !== null && read(draft.text) === undefined;

  // Also where the issue is open over a board, which Escape would close with the text in it.
  useEscape(() => setDraft(null), typing && draft !== null, false);

  // The value arrived, saved from here or elsewhere. What is still being typed stays.
  useEffect(() => {
    setDraft((current) => (typing && current && current.text !== shown ? { ...current, sent: false } : null));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shown]);

  async function save(typed: Draft<Value>): Promise<void> {
    const next = valueToSave(typed, value, read);

    if (next !== undefined) {
      setRefused(false);
      setDraft({ ...typed, from: next, sent: true });
      const taken = (await onSave(next)) !== false;
      setRefused(!taken);

      if (!taken) {
        // Not saved after all: the next try is sent, and going back to what is stored is not.
        setDraft((current) => current && { ...current, from: typed.from, sent: typed.sent });
      }
    } else if (read(typed.text) !== undefined && !typed.sent) {
      setDraft(null);
    }
  }

  return (
    <MarkedInput
      aria-label={name}
      {...input}
      className={`input-inline ${inline}`}
      placeholder="–"
      wrong={!typing && draft !== null && (unreadable ? t('This is not a number.') : refused && t('This was not saved.'))}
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
        const typed = { from: value, ...draft, text: event.target.value };
        setDraft(typed);

        // A day picked in the calendar is whole. One typed goes through others on its way: the year 2026
        // through 2, 20 and 202.
        if (type === 'date' && !byKeys.current) {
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
  );
}
