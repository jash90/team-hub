import { useModules } from '../modules.ts';
import { t } from '../i18n/index.ts';
import { navigate } from '../router.tsx';
import { useSession } from '../session.tsx';
import { Button, Empty } from './ui.tsx';

/** The projects people work in: those that are not archived. */
export function useCurrentProjects() {
  return useSession().boot.projects.filter((project) => !project.archived);
}

/** Stands in for what needs a project while there is none, with the ways to get one. */
export function NoProjects({ onLeave }: { onLeave?: () => void }) {
  const { boot, user } = useSession();
  const sources = useModules().flatMap((module) => (module.projectSource && (!module.projectSource.adminOnly || user.orgRole === 'owner') ? [module.projectSource] : []));
  const archived = boot.projects.filter((project) => project.archived).length;

  function go(path: string): void {
    onLeave?.();
    navigate(path);
  }

  return (
    <Empty icon="folder" title={archived > 0 ? t('Every project is archived') : t('No projects yet')}>
      <p className="empty-text">{t('A project holds issues, a board, sprints and releases. Start one here or bring one from elsewhere.')}</p>
      <div className="empty-actions">
        <Button variant="primary" icon="plus" onClick={() => go('/projects?new=1')}>
          {t('New project')}
        </Button>
        {sources.map((source) => (
          <Button key={source.path} icon="download" onClick={() => go(source.path)}>
            {source.label()}
          </Button>
        ))}
        {archived > 0 && (
          <Button icon="folder" onClick={() => go('/projects?archived=1')}>
            {t('Show archived ({count})', { count: archived })}
          </Button>
        )}
      </div>
    </Empty>
  );
}

/** The address names a project that is not there, or not for this person. */
export function NoSuchProject({ projectKey }: { projectKey: string }) {
  return (
    <Empty icon="folder" title={t('There is no project {key}', { key: projectKey })}>
      <p className="empty-text">{t('It may have been deleted, or only its members can see it.')}</p>
      <div className="empty-actions">
        <Button variant="primary" icon="folder" onClick={() => navigate('/projects')}>
          {t('All projects')}
        </Button>
      </div>
    </Empty>
  );
}
