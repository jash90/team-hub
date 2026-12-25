import { useEffect, useId, useState } from 'react';

import { api, query } from '../api.ts';
import type { QueryFieldInfo } from '../bindings/QueryFieldInfo.ts';
import type { SearchResult } from '../bindings/SearchResult.ts';
import { t } from '../i18n/index.ts';
import { translateServer } from '../i18n/server.ts';
import { useRemote } from '../session.tsx';
import { QueryHints, withClause } from './query-hints.tsx';
import { Button } from './ui.tsx';

type QueryInputProps = {
  value: string;
  onChange: (value: string) => void;
  required?: boolean;
  placeholder?: string;
  /** What the server said against the query when it was sent, until the text changes. */
  refusal?: string | null;
};

/**
 * A query, written the way the search view writes one: the same list of fields to pick
 * from, and the server's word on whether it understands the text, while it is typed.
 */
export function QueryInput({ value, onChange, required, placeholder = 'status = "To Do" AND created >= -1d ORDER BY priority', refusal }: QueryInputProps) {
  const fields = useRemote(() => api.get<QueryFieldInfo[]>('/api/search/fields'), []);
  const [hints, setHints] = useState<HTMLElement | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const id = useId();
  const shown = refusal ?? problem;

  useEffect(() => {
    if (!value.trim()) {
      setProblem(null);

      return undefined;
    }

    const timer = window.setTimeout(() => {
      api
        .get<SearchResult>(`/api/search${query({ q: value, limit: 1 })}`)
        .then((result) => setProblem(result.error ? `${translateServer(result.error.message)} (${t('at character {position}', { position: result.error.position + 1 })})` : null))
        .catch(() => setProblem(null));
    }, 350);

    return () => window.clearTimeout(timer);
  }, [value]);

  return (
    <>
      <span className="task-query">
        <input
          className={shown ? 'input input-mono input-error' : 'input input-mono'}
          spellCheck={false}
          required={required}
          aria-invalid={shown ? true : undefined}
          aria-describedby={shown ? id : undefined}
          value={value}
          placeholder={placeholder}
          onChange={(event) => onChange(event.target.value)}
        />
        <Button icon="info" onClick={(event) => setHints(hints ? null : event.currentTarget.parentElement)}>
          {t('Fields')}
        </Button>
      </span>
      {shown && (
        <span id={id} className="field-hint task-field-problem">
          {shown}
        </span>
      )}
      {hints && fields.data && <QueryHints anchor={hints} fields={fields.data} onPick={(example) => onChange(withClause(value, example))} onClose={() => setHints(null)} />}
    </>
  );
}
