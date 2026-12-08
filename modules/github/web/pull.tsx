import { api } from '@/api.ts';
import type { GithubCheckRun } from '@/bindings/GithubCheckRun.ts';
import type { GithubPrDetail } from '@/bindings/GithubPrDetail.ts';
import { Icon } from '@/components/icon.tsx';
import { IssueKey } from '@/components/issue-bits.tsx';
import { Markdown } from '@/components/markdown.tsx';
import { Empty, ErrorNote, SkeletonDetail, Tag } from '@/components/ui.tsx';
import { formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link } from '@/router.tsx';
import { useRemote } from '@/session.tsx';

import { PullConversation } from './conversation.tsx';
import { PullFiles } from './files.tsx';
import { PullActions } from './pull-actions.tsx';
import { ChecksTag, ReviewTag, STATE_ICON } from './pr-bits.tsx';

const RUN_TONE: Record<GithubCheckRun['state'], 'green' | 'red' | 'amber'> = { passing: 'green', failing: 'red', running: 'amber' };

/** A pull request on its own page: description, conversation, branches, commits and checks, with GitHub one link away. */
export function PullView({ id }: { id: number }) {
  const detail = useRemote(() => api.get<GithubPrDetail>(`/api/m/github/pulls/${id}`), [id]);

  if (detail.error && !detail.data) {
    return <ErrorNote message={detail.error} />;
  }

  if (!detail.data) {
    return (
      <div className="view pr-view">
        <SkeletonDetail fields={4} lines={5} />
      </div>
    );
  }

  const { pr, body, commits, checkRuns, commitsError, checksError, actions, headSha } = detail.data;
  const unread = (error: string) => <p className="muted">{t('Read from GitHub, which could not be asked: {reason}', { reason: translateServer(error) })}</p>;
  const state = pr.draft && pr.state === 'open' ? 'draft' : pr.state;

  return (
    <div className="view pr-view">
      <Link href={`/p/${pr.projectKey}/code`} className="pr-back">
        <Icon name="chevronLeft" size={14} />
        {t('Code')}
      </Link>
      <header className="view-head">
        <div>
          <h1>
            {pr.title} <span className="muted">#{pr.number}</span>
          </h1>
          <p className="pr-meta">
            <span className={`pr-state pr-${state}`}>
              <Icon name={STATE_ICON[pr.state]} size={14} />
              {state === 'draft' ? t('draft') : t(pr.state)}
            </span>
            <span className="muted">
              {pr.repo}
              {pr.author && ` · ${pr.author}`}
            </span>
            <span className="muted mono" title={t('{head} into {base}', { head: pr.headRef, base: pr.baseRef })}>
              {pr.headRef} → {pr.baseRef}
            </span>
            {pr.state === 'open' && <ReviewTag review={pr.review} />}
            {pr.state === 'open' && <ChecksTag checks={pr.checks} />}
            {pr.additions !== null && (
              <span className="muted mono">
                +{pr.additions} −{pr.deletions ?? 0}
              </span>
            )}
            <span className="muted" title={formatDateTime(pr.mergedAt ?? pr.updatedAt)}>
              {timeAgo(pr.mergedAt ?? pr.updatedAt)}
            </span>
          </p>
          {pr.issueKeys.length > 0 && (
            <p className="pr-meta">
              {pr.issueKeys.map((key) => (
                <IssueKey key={key} issue={{ key }} />
              ))}
            </p>
          )}
        </div>
        <div className="pr-head-actions">
          <PullActions pr={pr} actions={actions} headSha={headSha} onDone={() => void detail.reload()} />
          <a className="button button-default button-md" href={pr.url} target="_blank" rel="noreferrer">
            <Icon name="external" size={14} />
            {t('Open on GitHub')}
          </a>
        </div>
      </header>

      <section className="panel pr-section">
        <header className="panel-head">
          <h2>{t('Description')}</h2>
        </header>
        {body.trim() ? <Markdown text={body} /> : <p className="muted">{t('No description.')}</p>}
      </section>

      <PullConversation key={pr.id} pr={pr} headSha={headSha} onReviewed={() => void detail.reload()} />

      <section className="panel pr-section">
        <header className="panel-head">
          <h2>{t('Checks')}</h2>
          {!checksError && <span className="tab-count">{checkRuns.length}</span>}
        </header>
        {checksError ? (
          unread(checksError)
        ) : checkRuns.length === 0 ? (
          <p className="muted">{t('No checks ran on the last commit.')}</p>
        ) : (
          checkRuns.map((run, index) => (
            <div key={`${run.name}-${index}`} className="pr-check-row">
              <Tag tone={RUN_TONE[run.state]}>{run.conclusion ? t(run.conclusion) : t('running')}</Tag>
              {run.url ? (
                <a href={run.url} target="_blank" rel="noreferrer">
                  {run.name}
                </a>
              ) : (
                <span>{run.name}</span>
              )}
            </div>
          ))
        )}
      </section>

      <section className="panel pr-section">
        <header className="panel-head">
          <h2>{t('Commits')}</h2>
          {!commitsError && <span className="tab-count">{commits.length}</span>}
        </header>
        {commitsError ? (
          unread(commitsError)
        ) : commits.length === 0 ? (
          <Empty icon="commit" title={t('No commits')} />
        ) : (
          commits.map((commit) => (
            <div key={commit.sha} className="pr-commit-row">
              <a href={commit.url} target="_blank" rel="noreferrer" className="mono">
                {commit.sha.slice(0, 7)}
              </a>
              <span className="pr-commit-message">{commit.message.split('\n')[0]}</span>
              <span className="muted">
                {commit.authorLogin ?? commit.authorName}
                {commit.committedAt && ` · ${timeAgo(commit.committedAt)}`}
              </span>
            </div>
          ))
        )}
      </section>

      <PullFiles key={pr.id} id={pr.id} url={pr.url} />
    </div>
  );
}
