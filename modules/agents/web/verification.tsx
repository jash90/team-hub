import { useState } from 'react';
import { api } from '@/api.ts';
import type { ProjectRepository } from '@/bindings/ProjectRepository.ts';
import { Button, ErrorNote, Field, useBusy } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { useRemote } from '@/session.tsx';

export type Verification = { repo: string; branch: string; paths: string[]; expectedSha?: string; shareWithModel: boolean };
export const emptyVerification: Verification = { repo: '', branch: '', paths: [], shareWithModel: false };

export function requestFor(value: Verification | null): Verification | undefined {
  if (!value) return undefined;
  return { ...value, branch: value.branch.trim(), paths: value.paths.map((path) => path.trim()).filter(Boolean) };
}

export function incomplete(value: Verification | null) {
  const request = requestFor(value);
  return !!request && (!request.shareWithModel || !request.repo || !request.branch || request.paths.length < 1 ||
    request.paths.length > 6 || new Set(request.paths).size !== request.paths.length);
}

type Props = { projectKey: string; query?: string; issueKey?: string; value: Verification | null; onChange: (value: Verification | null) => void };

export function VerificationFields({ projectKey, value, onChange, query, issueKey }: Props) {
  const repositories = useRemote(
    () => value && projectKey ? api.get<ProjectRepository[]>(`/api/projects/${encodeURIComponent(projectKey)}/repositories`) : Promise.resolve([]),
    [projectKey, !!value],
    (event) => event.kind === 'project.repositories',
  );
  return <>
    <label className="check"><input type="checkbox" checked={!!value} onChange={(e) => onChange(e.target.checked ? emptyVerification : null)} />
      {t('Check repository files before drafting')}
    </label>
    {value && <>
      <p className="muted">{t('Requires your linked GitHub account and a connected repository. The agent checks only the selected files. If verification fails, no draft is made. You approve each proposal.')}</p>
      {repositories.error && <ErrorNote message={repositories.error} />}
      {repositories.data?.length === 0 && <p className="muted">{t('No connected repositories')}</p>}
      <Field label={t('Repository')}>
        <select className="input" value={value.repo} onChange={(e) => {
          const repo = e.target.value;
          const branch = repositories.data?.find((r) => r.fullName === repo)?.defaultBranch ?? '';
          onChange({ ...emptyVerification, repo, branch });
        }}>
          <option value="">{t('Select a repository')}</option>
          {repositories.data?.map((repo) => <option key={repo.fullName} value={repo.fullName}>{repo.fullName}</option>)}
        </select>
      </Field>
      <Field label={t('Branch')}>
        <input className="input" value={value.branch} onChange={(e) => onChange({ ...value, branch: e.target.value, expectedSha: undefined, shareWithModel: false })} />
      </Field>
      {value.repo && value.branch.trim() && <SourceSuggestions key={JSON.stringify([projectKey, value.repo, value.branch])}
        projectKey={projectKey} query={query} issueKey={issueKey} value={value} onChange={onChange} />}
      <Field label={t('Source files')} hint={t('Enter one to six repository-relative paths, one per line. Maximum 64 KiB in total. Do not select secrets.')}>
        <textarea className="input" rows={3} placeholder="src/index.ts" value={value.paths.join('\n')}
          onChange={(e) => onChange({ ...value, paths: e.target.value.split('\n'), shareWithModel: false })} />
      </Field>
      <label className="check"><input type="checkbox" checked={value.shareWithModel}
        onChange={(e) => onChange({ ...value, shareWithModel: e.target.checked })} />
        {t('Send these files to the configured AI provider. The project can see the file paths, commit and conclusions.')}
      </label>
    </>}
  </>;
}

type Suggestions = { sha: string; paths: string[] };

function SourceSuggestions({ projectKey, value, onChange, query, issueKey }: Props & { value: Verification }) {
  const [keywords, setKeywords] = useState('');
  const [result, setResult] = useState<Suggestions>();
  const [busy, run] = useBusy();
  const selected = requestFor(value)?.paths ?? [];
  function find() {
    setResult(undefined);
    void run(async () => {
      const found = await api.post<Suggestions>(`/api/m/agents/projects/${encodeURIComponent(projectKey)}/source-paths`, {
        repo: value.repo, branch: value.branch.trim(), query: keywords + ' ' + (query ?? ''), issueKey,
      });
      setResult(found);
    });
  }
  return <div className="form">
    <Field label={t('File name or keywords (optional)')} hint={t('Matches use the issue title, request and keywords. Select files to include.')}>
      <input className="input" value={keywords} onChange={(e) => setKeywords(e.target.value)} />
    </Field>
    <Button type="button" disabled={busy || (!issueKey && !keywords.trim() && !query?.trim())} onClick={find}>{t('Find matching files')}</Button>
    {result && <>
      <code className="muted">{result.sha}</code>
      {!result.paths.length && <span className="muted">{t('No matching paths. Try a file name or enter paths below.')}</span>}
      {result.paths.map((path) => <label key={path} className="check">
        <input type="checkbox" checked={selected.includes(path)} disabled={!selected.includes(path) && selected.length >= 6}
          onChange={(e) => onChange({ ...value, paths: e.target.checked ? [...selected, path] : selected.filter((item) => item !== path),
            expectedSha: result.sha, shareWithModel: false })} />
        <code style={{ overflowWrap: 'anywhere' }}>{path}</code>
      </label>)}
    </>}
  </div>;
}
