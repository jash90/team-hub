import { api } from '@/api.ts';
import type { E2eSuiteFolders } from '@/bindings/E2eSuiteFolders.ts';
import { SuggestionInput } from '@/components/suggestion-input.tsx';
import { Tag } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { useRemote } from '@/session.tsx';

import { BASE } from './shared.tsx';

type Props = {
  projectKey: string;
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
};

/**
 * The folder that narrows where runners look for suites: one picked from the folders their lists
 * found suites in, each with the branch it was last seen on, or any folder typed (it may be on a
 * branch no runner has listed). Until a runner lists a branch it is a plain field that says so.
 */
export function FolderInput({ projectKey, value, onChange, disabled }: Props) {
  const found = useRemote(() => api.get<E2eSuiteFolders>(`${BASE}/projects/${projectKey}/suites`), [projectKey]);
  const folders = found.data?.folders ?? [];
  const seenOn = new Map(folders.map((folder) => [folder.dir, folder.gitRef]));

  return (
    <>
      <SuggestionInput
        value={value}
        onChange={onChange}
        suggestions={folders.map((folder) => folder.dir)}
        placeholder={t('the whole repository')}
        disabled={disabled}
        icon="folder"
        listLabel={t('Folders with a suite')}
        toggleLabel={t('Show the folders with a suite')}
        moreLabel={(shown, count) => t('{shown} of {count} folders shown. Type to find the others.', { shown, count })}
        render={(dir) => (
          <>
            <span className="mono">{dir}</span>
            <Tag tone="neutral">{seenOn.get(dir)}</Tag>
          </>
        )}
      />
      {found.data && folders.length === 0 && !disabled && (
        <span className="field-hint">{t('The folders with a suite are offered here once a runner lists the tests of a branch (Tests → Run tests).')}</span>
      )}
    </>
  );
}
