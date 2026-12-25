import { useMemo, useState, type ReactNode } from 'react';

import { api } from '../api.ts';
import type { ActivityItem } from '../bindings/ActivityItem.ts';
import type { Dashboard } from '../bindings/Dashboard.ts';
import type { IssueRow } from '../bindings/IssueRow.ts';
import type { Project } from '../bindings/Project.ts';
import { IssueKey, IssueLine } from '../components/issue-bits.tsx';
import { NoProjects, useCurrentProjects } from '../components/no-projects.tsx';
import { Avatar, Button, ErrorNote, ProgressBar, SkeletonRows } from '../components/ui.tsx';
import { countOf, formatDate, t, timeAgo } from '../i18n/index.ts';
import { useModules } from '../modules.ts';
import { usePhone } from '../phone.ts';
import { Link } from '../router.tsx';
import { ISSUES_PACE, changesIssues, useRemote, useSession } from '../session.tsx';
import { DashboardPlaceholder } from './placeholders.tsx';

/** The configurations of the projects whose issues are on screen. */
function useProjectsOf(issues: IssueRow[]): Map<number, Project> {
  const { boot } = useSession();
  const keys = useMemo(
    () =>
      Array.from(new Set(issues.map((issue) => issue.projectId)))
        .map((id) => boot.projects.find((project) => project.id === id)?.key)
        .filter((key): key is string => Boolean(key))
        .sort(),
    [issues, boot.projects],
  );
  const loaded = useRemote(() => Promise.all(keys.map((key) => api.get<Project>(`/api/projects/${key}`))), [keys.join(',')]);

  return useMemo(() => new Map((loaded.data ?? []).map((project) => [project.id, project])), [loaded.data]);
}

function Section({ title, count, children }: { title: string; count?: number; children: ReactNode }) {
  return (
    <section className="panel">
      <header className="panel-head">
        <h2>{title}</h2>
        {count !== undefined && <span className="tab-count">{count}</span>}
      </header>
      {children}
    </section>
  );
}

/** The lists opened to their end since the page was loaded: Back returns to a place in them. */
const opened = new Set<string>();

/** On a phone a long list shows its first rows and a button for the rest. */
function FirstRows({ name, first, children }: { name: string; first: number; children: ReactNode[] }) {
  const phone = usePhone();
  const [all, setAll] = useState(() => opened.has(name));

  function showAll(): void {
    opened.add(name);
    setAll(true);
  }

  const whole = !phone || all || children.length <= first + 1;

  // One shape for both: rows built anew would lose the place on the screen.
  return (
    <>
      {whole ? children : children.slice(0, first)}
      {!whole && (
        <Button variant="ghost" className="show-all" onClick={showAll}>
          {t('Show all {count}', { count: children.length })}
        </Button>
      )}
    </>
  );
}

const EVENT_TEXT: Record<string, string> = {
  'issue.created': 'created',
  'issue.updated': 'updated',
  'issue.transitioned': 'moved',
  'issue.deleted': 'deleted',
  'comment.created': 'commented on',
  'worklog.added': 'logged work on',
  'sprint.started': 'started sprint',
  'sprint.completed': 'completed sprint',
  'sprint.created': 'created sprint',
  'version.released': 'released version',
  'version.created': 'created version',
  'project.created': 'created project',
  'github.pr': 'pull request',
  'page.created': 'created page',
  'page.updated': 'edited page',
};

/** What people did to a scheduled task; its runs are announced the same way and are not news. */
const TASK_TEXT: Record<string, string> = {
  created: 'added to the schedule:',
  changed: 'changed in the schedule:',
  deleted: 'removed from the schedule:',
};

function eventText(item: ActivityItem): string | undefined {
  if (onGitlab(item)) {
    return 'merge request';
  }

  return item.kind === 'task.updated' ? TASK_TEXT[String((item.payload as Record<string, unknown> | null)?.change ?? '')] : EVENT_TEXT[item.kind];
}

/** Whether it is about a merge request, which GitLab writes `!7`. */
function onGitlab(item: ActivityItem): boolean {
  return item.kind === 'github.pr' && (item.payload as Record<string, unknown> | null)?.host === 'gitlab';
}

export function ActivityFeed({ items }: { items: ActivityItem[] }) {
  const { userById } = useSession();

  return (
    <div className="feed">
      <FirstRows name="feed" first={10}>
        {items.filter(eventText).map((item) => {
          const person = userById(item.actorId);
          const payload = item.payload as Record<string, string | number | null>;

          return (
            <div key={item.id} className="feed-row">
              <Avatar user={person} size={22} label={person?.name ?? item.actorLabel ?? undefined} />
              <span className="feed-text">
                <strong>{person?.name ?? item.actorLabel ?? t('Someone')}</strong> {t(eventText(item) ?? '')}{' '}
                {item.kind === 'github.pr' && (
                  <>
                    <a href={String(payload.url ?? '#')} target="_blank" rel="noreferrer">
                      {onGitlab(item) ? '!' : '#'}
                      {payload.number}
                    </a>{' '}
                    {t(String(payload.action ?? ''))}{' '}
                  </>
                )}
                {item.issueKey ? (
                  <>
                    <IssueKey issue={{ key: item.issueKey }} /> <span className="muted">{item.issueSummary}</span>
                  </>
                ) : (
                  <span>{String(payload.name ?? payload.title ?? payload.key ?? '')}</span>
                )}
                {item.kind === 'issue.transitioned' && payload.to && <span className="muted"> → {payload.to}</span>}
              </span>
              <span className="muted feed-time">{timeAgo(item.at)}</span>
            </div>
          );
        })}
      </FirstRows>
    </div>
  );
}

export function DashboardView() {
  const { user } = useSession();
  const modules = useModules();
  const dashboard = useRemote(
    () => api.get<Dashboard>('/api/dashboard'),
    [],
    changesIssues,
    ISSUES_PACE,
  );
  const activity = useRemote(
    () => api.get<ActivityItem[]>('/api/activity?limit=40'),
    [],
    () => true,
  );
  const data = dashboard.data;
  const current = useCurrentProjects();
  const issues = useMemo(() => (data ? [...data.assigned, ...data.reported, ...data.watching, ...data.recentlyDone] : []), [data]);
  const projects = useProjectsOf(issues);

  if (dashboard.error && !data) {
    return <ErrorNote message={dashboard.error} />;
  }

  if (!data) {
    return <DashboardPlaceholder />;
  }

  if (current.length === 0) {
    return (
      <div className="view">
        <header className="view-head">
          <div>
            <h1>{t('Hello, {name}', { name: user.name.split(' ')[0] })}</h1>
          </div>
        </header>
        <NoProjects />
      </div>
    );
  }

  const category = (issue: IssueRow) => projects.get(issue.projectId)?.statuses.find((status) => status.id === issue.statusId)?.category;
  const inProgress = data.assigned.filter((issue) => category(issue) === 'in_progress');
  const todo = data.assigned.filter((issue) => category(issue) !== 'in_progress');
  const lines = (name: string, list: IssueRow[]) => (
    <FirstRows name={name} first={5}>
      {list.map((issue) => (
        <IssueLine key={issue.id} issue={issue} project={projects.get(issue.projectId)} />
      ))}
    </FirstRows>
  );

  return (
    <div className="view">
      <header className="view-head">
        <div>
          <h1>{t('Hello, {name}', { name: user.name.split(' ')[0] })}</h1>
          <p className="muted">
            {countOf(data.assigned.length, 'open issue assigned to you', 'open issues assigned to you')}
          </p>
        </div>
      </header>

      {data.activeSprints.length > 0 && (
        <div className="sprint-cards">
          {data.activeSprints.map((entry) => (
            <Link key={entry.sprint.id} href={`/p/${entry.projectKey}/board`} className="sprint-card">
              <span className="sprint-card-head">
                <span className="project-badge">{entry.projectKey}</span>
                <strong>{entry.sprint.name}</strong>
              </span>
              <ProgressBar done={entry.done} total={entry.total} />
              <span className="muted">
                {entry.done}/{countOf(entry.total, 'issue', 'issues')} · {entry.pointsDone}/{countOf(entry.points, 'pt', 'pts')} · {t('ends {when}', { when: formatDate(entry.sprint.endDate) })}
              </span>
            </Link>
          ))}
        </div>
      )}

      <div className="dashboard-grid">
        <div className="dashboard-main">
          <Section title={t('In progress')} count={inProgress.length}>
            {inProgress.length === 0 ? <p className="muted panel-empty">{t('Nothing in progress. Pick something from below.')}</p> : lines('progress', inProgress)}
          </Section>
          <Section title={t('To do')} count={todo.length}>
            {todo.length === 0 ? <p className="muted panel-empty">{t('Nothing waiting for you.')}</p> : lines('todo', todo)}
          </Section>
          {modules.map((module) => {
            const Part = module.dashboard;

            return Part && data.ext[module.id] !== undefined ? <Part key={module.id} data={data.ext[module.id]} /> : null;
          })}
          {data.reported.length > 0 && (
            <Section title={t('Reported by me')} count={data.reported.length}>
              {lines('reported', data.reported)}
            </Section>
          )}
          {data.watching.length > 0 && (
            <Section title={t('Watching')} count={data.watching.length}>
              {lines('watching', data.watching)}
            </Section>
          )}
          {data.recentlyDone.length > 0 && (
            <Section title={t('Recently done')} count={data.recentlyDone.length}>
              {lines('done', data.recentlyDone)}
            </Section>
          )}
        </div>
        <div className="dashboard-side">
          <Section title={t('Activity')}>
            {activity.data ? activity.data.length > 0 ? <ActivityFeed items={activity.data} /> : <p className="muted panel-empty">{t('Nothing has happened yet.')}</p> : activity.error ? <ErrorNote message={activity.error} /> : <SkeletonRows rows={4} />}
          </Section>
        </div>
      </div>
    </div>
  );
}
