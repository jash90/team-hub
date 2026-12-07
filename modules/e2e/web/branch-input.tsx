import { api } from '@/api.ts';
import type { E2eBranches } from '@/bindings/E2eBranches.ts';
import { SuggestionInput } from '@/components/suggestion-input.tsx';
import { Tag } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { useRemote } from '@/session.tsx';

import { BASE } from './shared.tsx';

type Props = {
  projectKey: string;
  /**
   * The saved repository: its branches are the ones offered, listed again when it changes. Left
   * out, the branches of whichever repository the project's tests use are offered.
   */
  savedRepo?: string | null;
  value: string;
  onChange: (value: string) => void;
  /** What an empty field means; the repository's default branch unless said otherwise. */
  placeholder?: string;
  disabled?: boolean;
};

/**
 * The ref a test job runs: a branch picked from the repository's list (the default one first),
 * or any branch, tag or commit typed. When the team's GitHub App does not reach the
 * repository it is a plain field that says why.
 */
export function BranchInput({ projectKey, savedRepo, value, onChange, placeholder, disabled }: Props) {
  const branches = useRemote(() => (savedRepo !== null ? api.get<E2eBranches>(`${BASE}/projects/${projectKey}/branches`) : Promise.resolve(null)), [projectKey, savedRepo]);
  const list = branches.data?.available ? branches.data : null;
  const reason = branches.data && !branches.data.available ? branches.data.reason : null;

  return (
    <>
      <SuggestionInput
        value={value}
        onChange={onChange}
        suggestions={list?.branches.map((branch) => branch.name) ?? []}
        placeholder={placeholder ?? list?.defaultBranch ?? 'main'}
        disabled={disabled}
        icon="branch"
        listLabel={t('Branches')}
        toggleLabel={t('Show branches')}
        moreLabel={(shown, count) => t('{shown} of {count} branches shown. Type to find the others.', { shown, count: list?.truncated ? `${count}+` : count })}
        render={(name) => (
          <>
            <span className="mono">{name}</span>
            {name === list?.defaultBranch && <Tag tone="neutral">{t('default')}</Tag>}
          </>
        )}
      />
      {reason && !disabled && <span className="field-hint">{translateServer(reason)}</span>}
    </>
  );
}
