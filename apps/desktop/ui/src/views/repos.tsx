// Projects of the server tied to clones on this computer.
import { useEffect, useState } from 'react';

import { Icon } from '@web/components/icon.tsx';
import { Button, Empty, ErrorNote, Skeleton, SkeletonGroup, SkeletonRows, Tag, toast, useBusy } from '@web/components/ui.tsx';
import { countOf, t } from '@web/i18n/index.ts';
import { core } from '../api.ts';
import type { RepoCandidates } from '../bindings/RepoCandidates.ts';
import type { RepoCheck } from '../bindings/RepoCheck.ts';
import type { RepoStatus } from '../bindings/RepoStatus.ts';
import type { RepositoriesFolder } from '../bindings/RepositoriesFolder.ts';
import { pickFolder } from '../bridge.ts';
import { useRemote } from '../live.ts';
import { useSession } from '../session.tsx';

function Clone({ repo, onChanged }: { repo: RepoStatus; onChanged: () => void }) {
  const { go } = useSession();
  const [busy, run] = useBusy();

  return (
    <div className="desk-clone">
      <div className="desk-clone-head">
        <Icon name="folder" size={14} />
        <code className="desk-clone-path" title={repo.mapping.path}>
          {repo.mapping.path}
        </code>
        {repo.error ? <Tag tone="red">{repo.error}</Tag> : repo.changedFiles === 0 ? <Tag tone="green">{t('clean')}</Tag> : <Tag tone="amber">{t('{count} changed', { count: repo.changedFiles })}</Tag>}
        {repo.remoteMatches === false && <Tag tone="red">{t('origin is another repository')}</Tag>}
        {repo.mapping.foundIn && <Tag tone="blue">{t('found in {folder}', { folder: repo.mapping.foundIn })}</Tag>}
        <span className="desk-grow" />
        <Button size="sm" variant="ghost" icon="trash" disabled={busy} onClick={async () => (await run(() => core.unmapRepo(repo.mapping.id), t('Removed')), onChanged())} aria-label={t('Remove')} title={t('Remove the mapping (the folder stays)')} />
      </div>
      <div className="desk-clone-facts muted">
        <span>
          {t('default branch')} <code>{repo.defaultBranch ?? '?'}</code>
        </span>
        {repo.currentBranch && (
          <span>
            {t('checked out')} <code>{repo.currentBranch}</code>
          </span>
        )}
        <span>{countOf(repo.worktrees.length, 'working tree', 'working trees')}</span>
      </div>
      {repo.worktrees.map((tree) => (
        <div key={tree.path} className="pr-row">
          <span className="pr-state pr-branch">
            <Icon name="branch" size={14} /> <code>{tree.head}</code>
          </span>
          <code className="pr-title" title={tree.path}>
            {tree.branch ?? t('(detached)')}
          </code>
          {tree.threadId !== null ? (
            <button type="button" className="link-button" onClick={() => go({ name: 'thread', id: tree.threadId ?? 0 })}>
              {t('thread #{id}', { id: tree.threadId })}
            </button>
          ) : (
            <span className="muted">{t('not a thread of this app')}</span>
          )}
        </div>
      ))}
    </div>
  );
}

/** Several clones of one repository in the repositories folder: the app does not guess, the person picks one. */
function Candidates({ projectKey, candidates, onChanged }: { projectKey: string; candidates: RepoCandidates; onChanged: () => void }) {
  const [busy, run] = useBusy();

  async function use(path: string): Promise<void> {
    if (await run(() => core.mapRepo(projectKey, path, candidates.githubRepo), t('Saved'))) {
      onChanged();
    }
  }

  return (
    <div className="note">
      <div>
        <div>{t('The repositories folder has several clones of {repo}; choose the one to use.', { repo: candidates.githubRepo })}</div>
        {candidates.paths.map((path) => (
          <div key={path} className="list-row">
            <Icon name="folder" size={14} />
            <code className="desk-clone-path" title={path}>
              {path}
            </code>
            <span className="desk-grow" />
            <Button size="sm" disabled={busy} onClick={() => use(path)}>
              {t('Use this folder')}
            </Button>
          </div>
        ))}
      </div>
    </div>
  );
}

function ProjectRepos({
  projectKey,
  name,
  clones,
  folder,
  taken,
  candidates,
  onChanged,
}: {
  projectKey: string;
  name: string;
  clones: RepoStatus[];
  folder: string | null;
  taken: string[];
  candidates: RepoCandidates[];
  onChanged: () => void;
}) {
  const code = useRemote(() => core.projectCode(projectKey), [projectKey]);
  const [check, setCheck] = useState<{ result: RepoCheck; githubRepo: string | null } | null>(null);
  const [busy, run] = useBusy();
  // The repository git is cloning now, and why the last clone did not work: git's reason is
  // long and says what to do, so it stays on the page instead of in a toast.
  const [cloning, setCloning] = useState<string | null>(null);
  const [cloneError, setCloneError] = useState<string | null>(null);
  // Clones are made from GitHub. A server of before GitLab gives no host.
  const connected = (code.data?.repos ?? []).filter((repo) => repo.host !== 'gitlab');
  const mapped = new Set(clones.map((clone) => clone.mapping.githubRepo?.toLowerCase()));
  // Repositories whose folder in the repositories folder is taken: Clone… asks where instead.
  const takenInFolder = new Set(taken.map((repo) => repo.toLowerCase()));

  async function pick(githubRepo: string | null): Promise<void> {
    const folder = await pickFolder(githubRepo ? t('The folder with your clone of {repo}', { repo: githubRepo }) : t('The folder with your clone'));

    if (folder) {
      setCheck({ result: await core.checkRepo(folder, githubRepo), githubRepo });
    }
  }

  // Into the repositories folder when there is one; `elsewhere`, or without one, into a folder chosen now.
  async function clone(githubRepo: string, elsewhere = false): Promise<void> {
    const intoFolder = folder !== null && !elsewhere;
    const parent = intoFolder ? null : await pickFolder(t('The folder to clone {repo} into (it gets a new folder named after the repository)', { repo: githubRepo }));

    if (!intoFolder && !parent) {
      return;
    }

    setCloning(githubRepo);
    setCloneError(null);

    try {
      await core.cloneRepo(projectKey, githubRepo, parent);
      toast(t('Cloned and mapped'));
      onChanged();
    } catch (reason) {
      setCloneError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setCloning(null);
    }
  }

  async function map(): Promise<void> {
    if (check && (await run(() => core.mapRepo(projectKey, check.result.path, check.githubRepo), t('Saved')))) {
      setCheck(null);
      onChanged();
    }
  }

  return (
    <section className="panel settings-card">
      <header className="panel-head">
        <span className="project-badge">{projectKey}</span>
        <h2>{name}</h2>
        <span className="desk-grow" />
        {connected.length === 0 && (
          <Button size="sm" icon="plus" onClick={() => pick(null)}>
            {t('Map a folder')}
          </Button>
        )}
      </header>
      {connected.map((repo) => {
        const intoFolder = folder !== null && !takenInFolder.has(repo.fullName.toLowerCase());

        return (
          <div key={repo.id} className="list-row">
            <Icon name="branch" size={14} />
            <strong>{repo.fullName}</strong>
            <span className="muted">{repo.defaultBranch}</span>
            <span className="desk-grow" />
            {mapped.has(repo.fullName.toLowerCase()) ? (
              <Tag tone="green">{t('mapped')}</Tag>
            ) : (
              <>
                <Button
                  size="sm"
                  icon="branch"
                  disabled={cloning !== null}
                  onClick={() => clone(repo.fullName, !intoFolder)}
                  title={intoFolder ? t('Clone the repository into {folder} with your own git sign-in, then map the clone', { folder }) : t('Clone the repository with your own git sign-in, then map the clone')}
                >
                  {cloning === repo.fullName ? t('Cloning…') : t('Clone…')}
                </Button>
                {intoFolder && (
                  <Button size="sm" variant="ghost" disabled={cloning !== null} onClick={() => clone(repo.fullName, true)}>
                    {t('Clone elsewhere…')}
                  </Button>
                )}
                <Button size="sm" icon="folder" disabled={cloning !== null} onClick={() => pick(repo.fullName)}>
                  {t('Choose the folder…')}
                </Button>
              </>
            )}
          </div>
        );
      })}
      {candidates.map((group) => (
        <Candidates key={group.githubRepo} projectKey={projectKey} candidates={group} onChanged={onChanged} />
      ))}
      {cloning && (
        <SkeletonGroup label={t('Cloning {repo}; a large repository takes a while.', { repo: cloning })}>
          <div className="list-row">
            <Icon name="folder" size={14} />
            <strong>{cloning}</strong>
            <Skeleton width={160} />
            <span className="desk-grow" />
            <span className="muted" aria-hidden="true">
              {t('Cloning {repo}; a large repository takes a while.', { repo: cloning })}
            </span>
          </div>
        </SkeletonGroup>
      )}
      {cloneError && <ErrorNote message={cloneError} />}
      {connected.length === 0 && clones.length === 0 && <p className="muted">{t('No repository is connected to this project on the server. You can still map a clone; its origin is then not checked.')}</p>}
      {check && (
        <div className={check.result.matches && check.result.isRepository ? 'note desk-check-ok' : 'note note-error'}>
          <div>
            <code>{check.result.path}</code>
            <div>{check.result.problem ?? t('origin is {url}, default branch {branch}', { url: check.result.remoteUrl ?? '—', branch: check.result.defaultBranch ?? '?' })}</div>
          </div>
          <span className="desk-grow" />
          {check.result.isRepository && check.result.matches && (
            <Button variant="primary" size="sm" disabled={busy} onClick={map}>
              {t('Use this folder')}
            </Button>
          )}
          <Button size="sm" onClick={() => setCheck(null)}>
            {t('Cancel')}
          </Button>
        </div>
      )}
      {clones.map((clone) => (
        <Clone key={clone.mapping.id} repo={clone} onChanged={onChanged} />
      ))}
    </section>
  );
}

/** The repositories folder of the settings, and a look into it now. */
function FolderBar({ view, onRescanned }: { view: RepositoriesFolder | undefined; onRescanned: (view: RepositoriesFolder) => void }) {
  const [busy, run] = useBusy();

  if (!view) {
    return null;
  }

  async function rescan(): Promise<void> {
    const scanned = await run(() => core.rescanRepos());

    if (scanned) {
      onRescanned(scanned);
    }
  }

  return (
    <section className="panel settings-card">
      <div className="list-row">
        <Icon name="folder" size={14} />
        {view.folder ? (
          <>
            <span>{t('Repositories folder')}</span>
            <code className="desk-clone-path" title={view.folder}>
              {view.folder}
            </code>
            <span className="desk-grow" />
            <Button size="sm" icon="refresh" disabled={busy} onClick={rescan} title={t('Look for clones in the repositories folder now')}>
              {t('Rescan')}
            </Button>
          </>
        ) : (
          <span className="muted">{t('No repositories folder. Set one in Settings to have the clones in it found, and new clones put there.')}</span>
        )}
      </div>
      {view.problem && <ErrorNote message={view.problem} />}
    </section>
  );
}

export function ReposView() {
  const { workspace } = useSession();
  const repos = useRemote(() => core.repos(), [], (event) => event.type === 'thread_changed');
  const folder = useRemote(() => core.repositoriesFolder(), []);
  const reloadFolder = folder.reload;

  // Read again after each list, keeping what it showed meanwhile: listing the repositories is
  // what looks into the folder.
  useEffect(() => {
    if (repos.data) {
      reloadFolder();
    }
  }, [repos.data, reloadFolder]);
  const projects = (workspace?.bootstrap.projects ?? []).filter((project) => !project.archived);
  const candidates = folder.data?.candidates ?? [];

  return (
    <div className="desk-view">
      <h1>{t('Repositories')}</h1>
      <p className="muted">{t('A thread works in a clone on this computer. Tie each project to the folder of its clone; the main checkout is never touched, every thread gets a working tree of its own beside it.')}</p>
      <FolderBar
        view={folder.data}
        onRescanned={(view) => {
          folder.set(view);
          repos.reload();
        }}
      />
      {repos.error && <ErrorNote message={repos.error} />}
      {!repos.data && !repos.error && <SkeletonRows rows={4} />}
      {projects.length === 0 && <Empty icon="folder" title={t('No projects yet')} />}
      {repos.data &&
        projects.map((project) => (
          <ProjectRepos
            key={project.key}
            projectKey={project.key}
            name={project.name}
            clones={repos.data?.filter((repo) => repo.mapping.projectKey === project.key) ?? []}
            folder={folder.data?.folder ?? null}
            taken={folder.data?.taken ?? []}
            candidates={candidates.filter((group) => group.projectKey === project.key)}
            onChanged={repos.reload}
          />
        ))}
    </div>
  );
}
