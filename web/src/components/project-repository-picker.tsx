import { api } from '@/api.ts';
import type { ProjectRepository } from '@/bindings/ProjectRepository.ts';
import { RepositoryInput } from '@/components/repository-input.tsx';
import { Picker, type Option } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { useRemote } from '@/session.tsx';

type Props = {
  projectKey: string;
  /** `owner/name`; empty for none. */
  value: string;
  onChange: (value: string) => void;
  /** What choosing no repository means here. */
  emptyLabel: string;
  disabled?: boolean;
};

/**
 * Which of the repositories connected to the project, or none. A value typed before, no longer
 * connected, stays a choice so opening the form does not lose it. A project with no repository
 * connected, or whose list cannot be read, gets a plain `owner/name` field instead.
 */
export function ProjectRepositoryPicker({ projectKey, value, onChange, emptyLabel, disabled }: Props) {
  const repositories = useRemote(
    () => api.get<ProjectRepository[]>(`/api/projects/${encodeURIComponent(projectKey)}/repositories`),
    [projectKey],
    (event) => event.kind === 'project.repositories',
  );
  const connected = repositories.data ?? [];

  // Nothing connected, or the list could not be read: the field still takes a typed name.
  if ((repositories.data && connected.length === 0) || (repositories.error && !repositories.data)) {
    return <RepositoryInput projectKey={projectKey} value={value} onChange={onChange} disabled={disabled} />;
  }

  const options: Option<string>[] = [
    { value: '', label: emptyLabel },
    ...connected.map((repository) => ({ value: repository.fullName, label: repository.fullName })),
  ];

  // GitHub names are not case-sensitive: `Acme/Web` typed once is the connected `acme/web`.
  const known = connected.find((repository) => repository.fullName.toLowerCase() === value.toLowerCase());

  if (value && !known) {
    options.push({ value, label: t('{name} (not connected to the project)', { name: value }) });
  }

  return <Picker value={known?.fullName ?? value} options={options} onChange={onChange} label={t('Repository')} disabled={disabled || !repositories.data} />;
}
