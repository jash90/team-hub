import { useEffect, useState } from 'react';
import { api } from '@/api.ts';
import { SuggestionInput } from '@/components/suggestion-input.tsx';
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

/**
 * An `owner/name` field that suggests the project's repositories and every one the GitHub App
 * reaches, in a list under the field. Any other name can still be typed. Without the GitHub
 * module, or with nothing to suggest, it is a plain field.
 */
export function RepositoryInput({ projectKey, value, onChange, placeholder = 'owner/repository', disabled, exclude = [] }: Props) {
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

  return (
    <SuggestionInput
      value={value}
      onChange={onChange}
      suggestions={suggestions.filter((name) => !hidden.has(name.toLowerCase()))}
      placeholder={placeholder}
      disabled={disabled}
      icon="book"
      separators={/[\s/]+/}
      listLabel={t('Repositories')}
      toggleLabel={t('Show repositories')}
      moreLabel={(shown, count) => t('{shown} of {count} repositories shown. Type to find the others.', { shown, count })}
      render={(name) => {
        const slash = name.indexOf('/');

        return (
          <span className="mono">
            <span className="muted">{name.slice(0, slash + 1)}</span>
            <strong>{name.slice(slash + 1)}</strong>
          </span>
        );
      }}
    />
  );
}
