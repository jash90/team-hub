import { useEffect, useId, useRef, useState, type KeyboardEvent } from 'react';
import { api } from '@/api.ts';
import { Icon } from '@/components/icon.tsx';
import { Popover } from '@/components/ui/popover.tsx';
import { t } from '@/i18n/index.ts';
import { useSession } from '@/session.tsx';

type Props = {
  /** The project whose people are asking: its own repositories are suggested first. */
  projectKey: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  disabled?: boolean;
  /** Repositories not to suggest, such as the ones already connected. */
  exclude?: string[];
};

/** Repositories listed at once; typing narrows the rest. */
const SHOWN = 50;

/**
 * An `owner/name` field that suggests the project's repositories and every one the GitHub App
 * reaches, in a list under the field. Any other name can still be typed. Without the GitHub
 * module, or with nothing to suggest, it is a plain field.
 */
export function RepositoryInput({ projectKey, value, onChange, placeholder = 'owner/repository', disabled, exclude = [] }: Props) {
  const listId = useId();
  const github = useSession().moduleEnabled('github');
  const [suggestions, setSuggestions] = useState<string[]>([]);
  const [box, setBox] = useState<HTMLDivElement | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const [open, setOpen] = useState(false);
  // Whether the field's text should narrow the list: not when the list opens on a name already chosen.
  const [narrowing, setNarrowing] = useState(false);
  const [cursor, setCursor] = useState(-1);

  useEffect(() => {
    if (!github) {
      return;
    }

    let current = true;

    api
      .get<string[]>(`/api/m/github/projects/${encodeURIComponent(projectKey)}/repo-suggestions`)
      .then((names) => current && setSuggestions(names))
      // Suggestions only help; the field works the same without them.
      .catch(() => current && setSuggestions([]));

    return () => {
      current = false;
    };
  }, [github, projectKey]);

  const hidden = new Set(exclude.map((name) => name.toLowerCase()));
  const offered = suggestions.filter((name) => !hidden.has(name.toLowerCase()));
  const words = narrowing ? value.toLowerCase().split(/[\s/]+/).filter(Boolean) : [];
  const matching = offered.filter((name) => words.every((word) => name.toLowerCase().includes(word)));
  const shown = matching.slice(0, SHOWN);
  // Nothing to pick means no list at all: a name nobody suggested is still a fine answer.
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

  function choose(name: string): void {
    onChange(name);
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
      // A highlighted repository is picked; otherwise Enter submits the form as typed.
      event.preventDefault();
      choose(shown[cursor]);
    }
  }

  const suggesting = offered.length > 0;

  // One wrapper in both states, so the input is not remounted (losing focus and caret) when
  // suggestions load or the last one is excluded.
  return (
    <div ref={setBox} className="repo-input">
      {suggesting && <Icon name="book" size={14} className="repo-input-icon" />}
      <input
        ref={input}
        className={suggesting ? 'input input-mono repo-input-field' : 'input input-mono'}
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
          className="repo-input-toggle"
          tabIndex={-1}
          aria-label={t('Show repositories')}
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
            <div className="picker-options" role="listbox" id={listId} aria-label={t('Repositories')}>
              {shown.map((name, index) => {
                const slash = name.indexOf('/');
                const chosen = name.toLowerCase() === value.trim().toLowerCase();

                return (
                  <div
                    key={name}
                    id={`${listId}-${index}`}
                    role="option"
                    aria-selected={index === cursor}
                    className={['picker-option', 'repo-option', index === cursor ? 'picker-cursor' : '', chosen ? 'picker-selected' : ''].join(' ')}
                    onMouseDown={(event) => event.preventDefault()}
                    onMouseEnter={() => setCursor(index)}
                    onClick={() => choose(name)}
                  >
                    <span className="picker-option-body">
                      <Icon name="book" size={13} className="repo-option-icon" />
                      <span className="mono">
                        <span className="muted">{name.slice(0, slash + 1)}</span>
                        <strong>{name.slice(slash + 1)}</strong>
                      </span>
                    </span>
                    {chosen && <Icon name="check" size={14} />}
                  </div>
                );
              })}
            </div>
            {matching.length > shown.length && (
              <div className="picker-none muted">{t('{shown} of {count} repositories shown. Type to find the others.', { shown: shown.length, count: matching.length })}</div>
            )}
          </div>
        </Popover>
      )}
    </div>
  );
}
