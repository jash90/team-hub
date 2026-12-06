import { useEffect, useId, useState } from 'react';
import { api } from '@/api.ts';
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

/**
 * An `owner/name` field that suggests the project's repositories and every one the GitHub App
 * reaches. Without the GitHub module it is a plain field.
 */
export function RepositoryInput({ projectKey, value, onChange, placeholder = 'owner/repository', disabled, exclude = [] }: Props) {
  const listId = useId();
  const github = useSession().moduleEnabled('github');
  const [suggestions, setSuggestions] = useState<string[]>([]);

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
  const shown = suggestions.filter((name) => !hidden.has(name.toLowerCase()));

  return (
    <>
      <input
        className="input input-mono"
        list={shown.length > 0 ? listId : undefined}
        autoComplete="off"
        spellCheck={false}
        value={value}
        placeholder={placeholder}
        disabled={disabled}
        onChange={(event) => onChange(event.target.value)}
      />
      {shown.length > 0 && (
        <datalist id={listId}>
          {shown.map((name) => (
            <option key={name} value={name} />
          ))}
        </datalist>
      )}
    </>
  );
}
