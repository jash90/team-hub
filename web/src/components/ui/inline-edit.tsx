import { useEffect, useState } from 'react';

/** What is typed, and the value it was typed over. */
type Draft = { text: string; from: string };

/**
 * What leaving the field saves: the text, if the person changed it. It is compared with what they
 * began from: `value` may have changed elsewhere meanwhile, and opening and leaving the field must not put
 * the old text back over it.
 */
export function textToSave(draft: Draft, value: string): string | null {
  const text = draft.text.trim();

  return text && text !== draft.from && text !== value ? text : null;
}

/** Text that turns into an input when clicked; Enter or leaving saves, Escape cancels. */
export function InlineEdit({ value, onSave, className, placeholder, multiline }: { value: string; onSave: (value: string) => void; className?: string; placeholder?: string; multiline?: boolean }) {
  const [editing, setEditing] = useState(false);
  // Kept after a save, so that a text the server refused is there when the field is opened again.
  const [draft, setDraft] = useState<Draft | null>(null);

  // The value arrived, saved from here or elsewhere: a text that waited for that has had its day. One
  // that is being typed stays (TEAM-195).
  useEffect(() => {
    if (!editing) {
      setDraft(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value]);

  function open(): void {
    setDraft(draft ?? { text: value, from: value });
    setEditing(true);
  }

  function finish(save: boolean): void {
    const text = save && draft ? textToSave(draft, value) : null;
    setEditing(false);

    if (text === null) {
      setDraft(null);
    } else {
      onSave(text);
    }
  }

  if (!editing || !draft) {
    return (
      <button type="button" className={`inline-edit ${className ?? ''}`} onClick={open}>
        {value || <span className="muted">{placeholder}</span>}
      </button>
    );
  }

  const type = (text: string) => setDraft({ ...draft, text });
  const shared = {
    autoFocus: true,
    className: `input inline-edit-input ${className ?? ''}`,
    value: draft.text,
    onBlur: () => finish(true),
  };

  return multiline ? (
    <textarea
      {...shared}
      rows={2}
      onChange={(event) => type(event.target.value)}
      onKeyDown={(event) => {
        if (event.key === 'Enter' && !event.shiftKey) {
          event.preventDefault();
          finish(true);
        } else if (event.key === 'Escape') {
          finish(false);
        }
      }}
    />
  ) : (
    <input
      {...shared}
      onChange={(event) => type(event.target.value)}
      onKeyDown={(event) => {
        if (event.key === 'Enter') {
          finish(true);
        } else if (event.key === 'Escape') {
          finish(false);
        }
      }}
    />
  );
}
