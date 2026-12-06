import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { Icon, type IconName } from '@/components/icon.tsx';
import { Popover } from '@/components/ui/popover.tsx';

type Props = {
  value: string;
  onChange: (value: string) => void;
  /** What to offer, best first. Empty: a plain field. */
  suggestions: string[];
  placeholder?: string;
  disabled?: boolean;
  /** Shown in the field and beside each suggestion. */
  icon: IconName;
  /** How one suggestion looks in the list; its text by default. */
  render?: (suggestion: string) => ReactNode;
  /** Splits the field's text into the words a suggestion must all contain. */
  separators?: RegExp;
  /** The list's name for screen readers, and the toggle's. */
  listLabel: string;
  toggleLabel: string;
  /** The line under a list cut short: how many are shown of how many match. */
  moreLabel: (shown: number, count: number) => string;
};

/** Suggestions listed at once; typing narrows the rest. */
const SHOWN = 50;

/**
 * A text field that suggests values in a list under itself, to search and pick from the
 * keyboard. Any other value can still be typed. With nothing to suggest it is a plain field.
 */
export function SuggestionInput({ value, onChange, suggestions, placeholder, disabled, icon, render, separators = /\s+/, listLabel, toggleLabel, moreLabel }: Props) {
  const listId = useId();
  const [box, setBox] = useState<HTMLDivElement | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const [open, setOpen] = useState(false);
  // Whether the field's text should narrow the list: not when the list opens on a value already chosen.
  const [narrowing, setNarrowing] = useState(false);
  const [cursor, setCursor] = useState(-1);

  const words = narrowing ? value.toLowerCase().split(separators).filter(Boolean) : [];
  const matching = suggestions.filter((suggestion) => words.every((word) => suggestion.toLowerCase().includes(word)));
  const shown = matching.slice(0, SHOWN);
  // Nothing to pick means no list at all: a value nobody suggested is still a fine answer.
  const expanded = open && !disabled && shown.length > 0;

  useEffect(() => {
    if (expanded && cursor >= 0) {
      document.getElementById(`${listId}-${cursor}`)?.scrollIntoView({ block: 'nearest' });
    }
  }, [expanded, cursor, listId]);

  function show(): void {
    setNarrowing(false);
    setCursor(-1);
    setOpen(true);
  }

  function close(): void {
    setOpen(false);
    setCursor(-1);
  }

  function choose(suggestion: string): void {
    onChange(suggestion);
    close();
  }

  function onKey(event: KeyboardEvent<HTMLInputElement>): void {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();

      if (!expanded) {
        show();
        return;
      }

      const step = event.key === 'ArrowDown' ? 1 : -1;
      setCursor((current) => Math.max(0, Math.min(current + step, shown.length - 1)));
    } else if (event.key === 'Enter' && expanded && shown[cursor]) {
      // A highlighted suggestion is picked; otherwise Enter submits the form as typed.
      event.preventDefault();
      choose(shown[cursor]);
    }
  }

  const suggesting = suggestions.length > 0;

  // One wrapper in both states, so the input is not remounted (losing focus and caret) when
  // suggestions load or the last one goes away.
  return (
    <div ref={setBox} className="suggest-input">
      {suggesting && <Icon name={icon} size={14} className="suggest-input-icon" />}
      <input
        ref={input}
        className={suggesting ? 'input input-mono suggest-input-field' : 'input input-mono'}
        autoComplete="off"
        spellCheck={false}
        value={value}
        placeholder={placeholder}
        disabled={disabled}
        role={suggesting ? 'combobox' : undefined}
        aria-autocomplete={suggesting ? 'list' : undefined}
        aria-expanded={suggesting ? expanded : undefined}
        aria-controls={expanded ? listId : undefined}
        aria-activedescendant={expanded && cursor >= 0 ? `${listId}-${cursor}` : undefined}
        onChange={(event) => {
          onChange(event.target.value);
          setNarrowing(true);
          setCursor(-1);
          setOpen(true);
        }}
        onFocus={() => suggesting && show()}
        onBlur={close}
        onKeyDown={onKey}
      />
      {suggesting && !disabled && (
        <button
          type="button"
          className="suggest-input-toggle"
          tabIndex={-1}
          aria-label={toggleLabel}
          // Keeps the field focused, so the list does not close and reopen under the click.
          onMouseDown={(event) => event.preventDefault()}
          onClick={() => {
            if (expanded) {
              close();
            } else {
              input.current?.focus();
              show();
            }
          }}
        >
          <Icon name="chevronDown" size={14} />
        </button>
      )}
      {expanded && box && (
        <Popover anchor={box} onClose={close} width={box.offsetWidth}>
          <div className="picker-panel">
            <div className="picker-options" role="listbox" id={listId} aria-label={listLabel}>
              {shown.map((suggestion, index) => {
                const chosen = suggestion.toLowerCase() === value.trim().toLowerCase();

                return (
                  <div
                    key={suggestion}
                    id={`${listId}-${index}`}
                    role="option"
                    aria-selected={index === cursor}
                    className={['picker-option', 'suggest-option', index === cursor ? 'picker-cursor' : '', chosen ? 'picker-selected' : ''].join(' ')}
                    onMouseDown={(event) => event.preventDefault()}
                    onMouseEnter={() => setCursor(index)}
                    onClick={() => choose(suggestion)}
                  >
                    <span className="picker-option-body">
                      <Icon name={icon} size={13} className="suggest-option-icon" />
                      {render ? render(suggestion) : <span className="mono">{suggestion}</span>}
                    </span>
                    {chosen && <Icon name="check" size={14} />}
                  </div>
                );
              })}
            </div>
            {matching.length > shown.length && <div className="picker-none muted">{moreLabel(shown.length, matching.length)}</div>}
          </div>
        </Popover>
      )}
    </div>
  );
}
