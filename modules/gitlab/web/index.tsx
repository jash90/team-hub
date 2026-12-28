import { useEffect, useState } from 'react';

import { api, errorMessage } from '@/api.ts';
import type { GitlabAvailable } from '@/bindings/GitlabAvailable.ts';
import type { GitlabConnection } from '@/bindings/GitlabConnection.ts';
import type { GitlabProjects } from '@/bindings/GitlabProjects.ts';
import type { GitlabRemoved } from '@/bindings/GitlabRemoved.ts';
import type { GitlabWebhook } from '@/bindings/GitlabWebhook.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { SuggestionInput } from '@/components/suggestion-input.tsx';
import { AskButton, Button, ErrorNote, Field, SettingsCard, SkeletonForm, useBusy } from '@/components/ui.tsx';
import { formatDate, formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import type { WebModule } from '@/modules.ts';
import { Link } from '@/router.tsx';
import { useRemote, useSession } from '@/session.tsx';

import { polish } from './pl.ts';

const CONNECTION = '/api/m/gitlab/connection';

function AdminSettings() {
  const connection = useRemote(() => api.get<GitlabConnection>(CONNECTION), []);

  if (!connection.data) {
    return connection.error ? <ErrorNote message={connection.error} /> : <SkeletonForm fields={2} />;
  }

  return <Connection connection={connection.data} onChanged={connection.set} />;
}

/** The organization's GitLab: whether it is read, and the address and token to read it with. */
function Connection({ connection, onChanged }: { connection: GitlabConnection; onChanged: (connection: GitlabConnection) => void }) {
  const [form, setForm] = useState({ baseUrl: connection.baseUrl, token: '' });
  const [busy, run] = useBusy();

  return (
    <SettingsCard
      title={t('Connection')}
      lead={t('Merge requests, branches and commits are read every 10 minutes, and at once where GitLab may tell team-hub of a change. They are shown on the issues they mention and move them by the rules of each project.')}
    >
      <div className="form">
        {connection.connected && <State connection={connection} />}
        {connection.webhooksLeft.length > 0 && <WebhooksLeft names={connection.webhooksLeft} />}
        <p>
          {t('An administrator of any project here can connect every GitLab project this token reaches, and everybody in their project then sees its merge requests, branches and commits. Use the token of an account made for this, a member only of the projects you want to show.')}
        </p>
        <p>
          {t('With the scope read_api, projects are read every 10 minutes. With the scope api and the role Maintainer in a project, team-hub also adds a webhook there, so that changes arrive at once. That webhook is all it writes to GitLab, but a token with the scope api can change everything its account can.')}
        </p>
        <form
          className="form"
          onSubmit={(event) => {
            event.preventDefault();
            void run(async () => {
              const saved = await api.put<GitlabConnection>(CONNECTION, form);
              onChanged(saved);
              setForm({ baseUrl: saved.baseUrl, token: '' });
            }, t('GitLab connected'));
          }}
        >
          <Field label={t('GitLab address')} hint={t('https://gitlab.com, or the address of your own GitLab.')}>
            <input className="input input-mono" type="url" value={form.baseUrl} onChange={(event) => setForm({ ...form, baseUrl: event.target.value })} placeholder="https://gitlab.com" />
          </Field>
          <Field
            label={t('Access token')}
            hint={
              connection.tokenHint
                ? t('A token ending in {hint} is stored, encrypted. Enter a new one to replace it.', { hint: connection.tokenHint })
                : t('It is kept encrypted and never shown again. GitLab’s tokens expire, usually after a year at most; enter a new one here before that.')
            }
          >
            <input className="input input-mono" type="password" autoComplete="off" value={form.token} onChange={(event) => setForm({ ...form, token: event.target.value })} />
          </Field>
          <div className="inline-form">
            <Button variant="primary" type="submit" disabled={busy || !form.baseUrl.trim() || !form.token.trim()}>
              {connection.connected ? t('Save') : t('Connect GitLab')}
            </Button>
            {connection.connected && (
              <AskButton
                variant="danger"
                disabled={busy}
                question={{
                  title: t('Remove the GitLab token?'),
                  body: t('GitLab is no longer read, and team-hub removes its webhooks there. What was read so far stays, and so do the connected projects, until somebody disconnects them.'),
                  confirm: t('Remove token'),
                }}
                onConfirm={async () => onChanged(await api.del<GitlabConnection>(CONNECTION))}
              >
                {t('Remove token')}
              </AskButton>
            )}
          </div>
        </form>
      </div>
    </SettingsCard>
  );
}

function State({ connection }: { connection: GitlabConnection }) {
  if (connection.error) {
    return (
      <p className="drift-note" role="status">
        <Icon name="alert" size={14} />
        {translateServer(connection.error)}. {t('GitLab is not read until you enter a new token.')}
      </p>
    );
  }

  return (
    <p role="status">
      {t('Connected as {name}.', { name: connection.username ?? '' })}{' '}
      {connection.expiresAt && `${t('The token expires on {date}.', { date: formatDate(connection.expiresAt) })} `}
      {t('Connected projects: {count}.', { count: connection.projects })}{' '}
      {connection.heldUntil && t('GitLab is asked too often and wants a pause: it is read again after {when}.', { when: formatDateTime(connection.heldUntil) })}
    </p>
  );
}

/** The webhooks GitLab did not let team-hub remove. */
function WebhooksLeft({ names }: { names: string[] }) {
  return (
    <p className="drift-note" role="status">
      <Icon name="alert" size={14} />
      {t('These webhooks may still be in GitLab: {names}. What they send does nothing here. To remove one, open the project on GitLab, then Settings → Webhooks.', { names: names.join(', ') })}
    </p>
  );
}

function ProjectSettings({ project }: { project: Project }) {
  const admin = project.role === 'admin';

  // The server tells the list to the project's administrators; everybody sees it in the Code tab.
  return admin ? <Repositories project={project} /> : <p className="muted">{t('Only a project administrator connects projects of GitLab.')}</p>;
}

function Repositories({ project }: { project: Project }) {
  const { boot } = useSession();
  const [left, setLeft] = useState<string[]>([]);
  const base = `/api/m/gitlab/projects/${project.key}`;
  const list = useRemote(
    () => api.get<GitlabProjects>(`${base}/repositories`),
    [project.key],
    (event) => event.projectId === project.id && event.kind === 'github.synced',
  );

  if (!list.data) {
    return list.error ? <ErrorNote message={list.error} /> : <SkeletonForm fields={2} />;
  }

  const { connected, error, repos, webhooks } = list.data;

  return (
    <div className="settings-body">
      <SettingsCard
        title={t('Projects on GitLab')}
        lead={t('Their merge requests, branches and commits are linked to issues by key: {key}-12 in a branch name, a commit message or a merge request title. What happens after a project is connected moves issues by the rules in Project settings → Code.', { key: project.key })}
      >
        {error && (
          <p className="drift-note" role="status">
            <Icon name="alert" size={14} />
            {translateServer(error)}
          </p>
        )}
        {left.length > 0 && <WebhooksLeft names={left} />}
        <table className="table table-plain settings-rows">
          <tbody>
            {repos.map((repo) => (
              <tr key={repo.id}>
                <td>
                  <span className="with-avatar">
                    <Icon name="gitlab" />
                    <a href={repo.url} target="_blank" rel="noreferrer" className="repo-path">
                      {repo.fullName}
                    </a>
                  </span>
                </td>
                <td className="muted">
                  {repo.lastSyncedAt ? t('synced {when}', { when: timeAgo(repo.lastSyncedAt) }) : !repo.syncError && t('being read for the first time')}
                  {repo.syncError && <span className="drift-note"> {translateServer(repo.syncError)}</span>}
                  {repo.lastSyncedAt && <Webhook webhook={webhooks.find((webhook) => webhook.repoId === repo.id)} />}
                </td>
                <td className="cell-actions">
                  <AskButton
                    size="sm"
                    variant="ghost"
                    icon="trash"
                    aria-label={t('Disconnect {name}', { name: repo.fullName })}
                    question={{
                      title: t('Disconnect {name}?', { name: repo.fullName }),
                      body: t('Its branches, commits and merge requests disappear from this project and its issues. On GitLab only team-hub’s webhook is removed.'),
                      confirm: t('Disconnect'),
                    }}
                    onConfirm={async () => {
                      const { webhookLeft } = await api.del<GitlabRemoved>(`/api/m/gitlab/repositories/${repo.id}`);
                      setLeft((before) => (webhookLeft ? [...before, repo.fullName] : before));
                      void list.reload();
                    }}
                  />
                </td>
              </tr>
            ))}
            {repos.length === 0 && (
              <tr>
                <td className="muted">{t('No project of GitLab connected yet.')}</td>
              </tr>
            )}
          </tbody>
        </table>
        {connected ? (
          // Another list connected means another list to choose from.
          !error && <ConnectProject key={repos.map((repo) => repo.id).join()} base={base} onConnected={list.set} />
        ) : (
          <p>
            {t('The organization is not connected to a GitLab.')}{' '}
            {boot.user?.orgRole === 'owner' ? <Link href="/settings/gitlab">{t('Connect it in Settings → GitLab')}</Link> : t('An owner of the organization connects it in Settings → GitLab.')}
          </p>
        )}
      </SettingsCard>
    </div>
  );
}

/** How a project's changes get here, and why not at once. */
function Webhook({ webhook }: { webhook: GitlabWebhook | undefined }) {
  if (!webhook) {
    return null;
  }

  if (webhook.live) {
    return <div>{t('changes arrive at once, the last {when}', { when: timeAgo(webhook.seenAt ?? '') })}</div>;
  }

  return <div>{webhook.error ? `${t('read every 10 minutes')}: ${translateServer(webhook.error)}` : t('read every 10 minutes; nothing has come through the webhook yet')}</div>;
}

/** Finds a project among those the organization's token reaches: GitLab is asked for each text typed. */
function ConnectProject({ base, onConnected }: { base: string; onConnected: (projects: GitlabProjects) => void }) {
  const [path, setPath] = useState('');
  const [known, setKnown] = useState<GitlabAvailable[]>([]);
  const [note, setNote] = useState<string | null>(null);
  const [busy, run] = useBusy();
  const chosen = known.find((project) => project.path === path.trim());
  const search = chosen ? null : path.trim();

  useEffect(() => {
    if (search === null) {
      setNote(null);
      return;
    }

    let current = true;
    const timer = window.setTimeout(
      () =>
        void api
          .get<GitlabAvailable[]>(`${base}/available?search=${encodeURIComponent(search)}`)
          .then((found) => {
            if (current) {
              const ids = new Set(found.map((project) => project.remoteId));
              setKnown((before) => [...found, ...before.filter((project) => !ids.has(project.remoteId))]);
              setNote(found.length === 0 ? t('Nothing found. The account of the token has to be a member of the project on GitLab.') : null);
            }
          })
          .catch((caught: unknown) => current && setNote(errorMessage(caught))),
      search ? 300 : 0,
    );

    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [base, search]);

  return (
    <div className="field">
      <form
        className="inline-form"
        onSubmit={(event) => {
          event.preventDefault();

          if (chosen) {
            void run(async () => onConnected(await api.post<GitlabProjects>(`${base}/repositories`, { remoteId: chosen.remoteId })), t('Project connected'));
          }
        }}
      >
        <SuggestionInput
          value={path}
          onChange={setPath}
          suggestions={known.filter((project) => !project.connected).map((project) => project.path)}
          placeholder={t('group/project')}
          icon="gitlab"
          separators={/[\s/]+/}
          listLabel={t('Projects on GitLab')}
          toggleLabel={t('Show projects on GitLab')}
          moreLabel={(shown, count) => t('{shown} of {count} projects shown. Type to find the others.', { shown, count })}
          render={(name) => <PathName path={name} />}
        />
        <Button type="submit" icon="plus" disabled={busy || !chosen || chosen.connected}>
          {t('Connect')}
        </Button>
      </form>
      <p className="field-hint" role="status">
        {chosen?.connected ? t('This project is connected to a project here already.') : note}
      </p>
    </div>
  );
}

/** A path with its last part standing out: groups in groups make it long. */
function PathName({ path }: { path: string }) {
  const slash = path.lastIndexOf('/');

  return (
    <span className="mono repo-path">
      <span className="muted">{path.slice(0, slash + 1)}</span>
      <strong>{path.slice(slash + 1)}</strong>
    </span>
  );
}

const gitlabModule: WebModule = {
  id: 'gitlab',
  projectSettings: [{ id: 'gitlab', label: () => 'GitLab', render: (project) => <ProjectSettings project={project} /> }],
  settings: [{ id: 'gitlab', label: () => 'GitLab', adminOnly: true, render: () => <AdminSettings /> }],
  polish,
};

export default gitlabModule;
