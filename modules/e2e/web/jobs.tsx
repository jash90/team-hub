import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';

import { api, query } from '@/api.ts';
import type { E2eJob } from '@/bindings/E2eJob.ts';
import type { E2eJobDetail } from '@/bindings/E2eJobDetail.ts';
import type { E2eJobState } from '@/bindings/E2eJobState.ts';
import type { E2eSettings } from '@/bindings/E2eSettings.ts';
import type { Project } from '@/bindings/Project.ts';
import type { Runner } from '@/bindings/Runner.ts';
import { Icon } from '@/components/icon.tsx';
import { Avatar, Button, Empty, ErrorNote, SkeletonDetail, Tag, attempt, useBusy } from '@/components/ui.tsx';
import { hereRunner } from '@/desktop.ts';
import { currentLanguage, formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link, navigate } from '@/router.tsx';
import { useProject, useRemote, useSession, type Remote } from '@/session.tsx';

import { modelFact, timeLimitFact } from './exploration.ts';
import { BackIcon } from './icons.tsx';
import { codexLimitOf, jobList, jobPage, untilText } from './job-list.ts';
import { ScenarioFacts } from './scenarios.tsx';
import { BASE, Origin, duration, jobPath, runPath } from './shared.tsx';

/** As many lines as the server keeps of a job's log. */
const LOG_LINES_KEPT = 2000;
const HISTORY_PAGE = 40;

const STATE_TEXT: Record<E2eJobState, string> = {
  queued: 'Waiting for a runner',
  claimed: 'Taken by a runner',
  running: 'Tests are running',
  succeeded: 'Job finished',
  failed: 'Job failed',
  cancelled: 'Job cancelled',
};
const STATE_TONE: Record<E2eJobState, 'neutral' | 'blue' | 'green' | 'red'> = { queued: 'neutral', claimed: 'blue', running: 'blue', succeeded: 'green', failed: 'red', cancelled: 'neutral' };
/** What a runner says it is doing, in the order it does it. Any other word is shown as it came. */
const STEPS: [string, string][] = [
  ['cloning', 'Cloning the repository'],
  ['installing', 'Installing dependencies'],
  ['running', 'Running the suite'],
  ['uploading', 'Sending the report and recordings'],
];
/** The steps of an exploration of the app (`e2e explore`). */
const EXPLORE_STEPS: [string, string][] = [
  ['cloning', 'Cloning the repository'],
  ['installing', 'Installing dependencies'],
  ['exploring', 'Exploring the app'],
  ['uploading', 'Sending the report and recording'],
];
/** The steps of a job that verifies the tests made from an exploration (TEAM-30). */
const SCENARIOS_STEPS: [string, string][] = [
  ['cloning', 'Cloning the repository'],
  ['installing', 'Installing dependencies'],
  ['verifying', 'Verifying the tests'],
  ['uploading', 'Sending the report'],
];
/** The steps of a run of a scenario composed in team-hub (TEAM-84): in team-hub's own suite, nothing is cloned. */
const SCENARIO_RUN_STEPS: [string, string][] = [
  ['installing', 'Installing dependencies'],
  ['running', 'Running the scenario'],
  ['uploading', 'Sending the report and recordings'],
];
/** The steps of a job that only lists a branch's tests. */
const LIST_STEPS: [string, string][] = [
  ['cloning', 'Cloning the repository'],
  ['installing', 'Installing dependencies'],
  ['listing', 'Listing the tests'],
  ['uploading', 'Sending the tests found'],
];
export const VIDEO_MODES: [string, string][] = [
  ['on', 'Record every attempt'],
  ['retain-on-failure', 'Record, keep the attempts that did not pass'],
  ['on-first-retry', 'Record the first retry only'],
  ['off', 'No recording'],
];

export function isActive(job: E2eJob): boolean {
  return job.state === 'queued' || job.state === 'claimed' || job.state === 'running';
}

/** What the step a runner says it is at means for this job: its kind's own words first (a scenario's run is "running" the scenario, not the suite). */
function stepText(job: E2eJob, step: string): string {
  const known = [...stepsOf(job), ...STEPS, ...LIST_STEPS, ...EXPLORE_STEPS, ...SCENARIOS_STEPS, ...SCENARIO_RUN_STEPS].find(([word]) => word === step);

  return known ? t(known[1]) : step;
}

function stepsOf(job: E2eJob): [string, string][] {
  return { list: LIST_STEPS, explore: EXPLORE_STEPS, scenarios: SCENARIOS_STEPS, 'scenario-run': SCENARIO_RUN_STEPS, run: STEPS }[job.kind];
}

/** The job's title: a run of the tests, a list of them, an exploration, the verification of the tests made from one, or a scenario's run. */
export function jobTitle(job: E2eJob): string {
  const title = { list: 'Test list #{id}', explore: 'Exploration #{id}', scenarios: 'Scenarios #{id}', 'scenario-run': 'Scenario run #{id}', run: 'Test job #{id}' }[job.kind];

  return t(title, { id: job.id });
}

export function JobStateTag({ job }: { job: E2eJob }) {
  const running =
    job.state === 'running'
      ? { list: 'Listing the tests', explore: 'Exploring the app', scenarios: 'Verifying the tests', 'scenario-run': 'Running the scenario', run: STATE_TEXT.running }[job.kind]
      : null;
  const text = running ?? STATE_TEXT[job.state];

  return <Tag tone={STATE_TONE[job.state]}>{job.cancelRequested && isActive(job) ? t('Stopping…') : t(text)}</Tag>;
}

// One extra finished row tells us whether a further page exists.
function panelJobs(project: Project, before?: number): Promise<E2eJob[]> {
  const params = query({ panel: true, limit: HISTORY_PAGE + 1, before });
  return api.get<E2eJob[]>(`${BASE}/projects/${project.key}/jobs${params}`);
}

export function useJobs(project: Project): Remote<E2eJob[]> {
  return useRemote(
    () => panelJobs(project),
    [project.key],
    (event) => event.projectId === project.id && event.kind === 'e2e.job',
  );
}

export function useTestSettings(project: Project): Remote<E2eSettings> {
  return useRemote(
    () => api.get<E2eSettings>(`${BASE}/projects/${project.key}/settings`),
    [project.key],
    (event) => event.projectId === project.id && (event.kind === 'e2e.settings' || event.kind === 'project.repositories'),
  );
}

/** The runners that take test jobs for this project, connected or not. */
export function useTestRunners(project: Project): Remote<Runner[]> {
  return useRemote(
    async () => {
      const all = await api.get<Runner[]>('/api/runners');

      return all.filter((runner) => runner.work.some((work) => work.module === 'e2e' && (work.projects === null || work.projects.some((key) => key.toUpperCase() === project.key))));
    },
    [project.key],
    (event) => event.projectId === project.id && event.kind === 'e2e.job',
  );
}

/** A runner a job can be sent to, as the dialogs that send one list it. */
export function RunnerLine({ runner, owner }: { runner: Runner; owner: string | undefined }) {
  const work = runner.work.find((entry) => entry.module === 'e2e');

  return (
    <span className="e2e-runner">
      <span className="e2e-runner-name">
        <span className={runner.online ? 'e2e-dot e2e-dot-on' : 'e2e-dot'} title={runner.online ? t('online') : t('offline')} />
        <strong>{runner.name}</strong>
        <span className="e2e-runner-kind">{runner.shared ? t('shared service') : runner.id === hereRunner() ? t('this computer') : runner.interactive ? t('computer') : t('service')}</span>
      </span>
      <span className="muted">
        {[owner, work?.pinnedOnly ? t('only what is sent to it') : '', runner.online ? '' : t('last seen {when}', { when: timeAgo(runner.lastSeenAt) })].filter(Boolean).join(' · ')}
      </span>
    </span>
  );
}

export function canEdit(project: Project): boolean {
  return project.role !== null && project.role !== 'viewer';
}

export async function cancel(job: E2eJob): Promise<void> {
  await attempt(() => api.post(`${BASE}/jobs/${job.id}/cancel`), job.state === 'queued' ? t('Job cancelled') : t('The runner is told to stop'));
}

// ---------- the project's jobs ----------

/** The locale a time is written in: the interface's language. */
function locale(): string {
  return currentLanguage() === 'pl' ? 'pl-PL' : 'en-GB';
}

/**
 * For whom a job that was sent to one runner waits, whether that runner is there, and, for an
 * exploration on the Codex sign-in, until when the sign-in is at its usage limit (TEAM-156).
 */
function WaitsFor({ job, runners }: { job: E2eJob; runners: Runner[] | undefined }) {
  if (job.state !== 'queued' || job.onRunner === null) {
    return null;
  }

  const connected = runners?.find((runner) => runner.id === job.onRunner)?.online ?? false;
  const now = Date.now();
  const limited = codexLimitOf(job, runners, now);

  return (
    <span className={connected || !runners ? 'e2e-job-waits' : 'e2e-job-waits e2e-job-waits-off'}>
      {t('waits for {name}', { name: job.onRunnerName ?? job.onRunner })}
      {runners && !connected && ` · ${t('not connected')}`}
      {limited !== null && ` · ${t('Codex usage limit until {time}', { time: untilText(limited, now, locale()) })}`}
    </span>
  );
}

function JobRow({ job, project, runners }: { job: E2eJob; project: Project; runners: Runner[] | undefined }) {
  const { userById } = useSession();
  const who = userById(job.requestedBy);
  const took = job.startedAt && job.finishedAt ? duration(Date.parse(job.finishedAt) - Date.parse(job.startedAt)) : '';

  return (
    <div className="e2e-job">
      <Link href={jobPath(project.key, job.id)} className="e2e-job-main">
        <JobStateTag job={job} />
        <span className="e2e-job-what">
          <strong>#{job.id}</strong>
          {job.kind === 'list' && <Tag tone="neutral">{t('test list')}</Tag>}
          {job.kind === 'explore' && <Tag tone="blue">{t('exploration')}</Tag>}
          {job.kind === 'scenarios' && <Tag tone="blue">{t('scenarios')}</Tag>}
          {job.kind === 'scenario-run' && <Tag tone="blue">{t('scenario')}</Tag>}
          <Origin branch={job.branch ?? job.ref} commit={job.commit} />
          {job.goal && (
            <span className="e2e-job-filter" title={job.goal}>
              {job.goal}
            </span>
          )}
          {job.filter && (
            <span className="mono e2e-job-filter" title={job.filter}>
              {job.filter}
            </span>
          )}
        </span>
        <span className="muted e2e-job-note">
          {isActive(job) && job.step && <span>{stepText(job, job.step)}</span>}
          <WaitsFor job={job} runners={runners} />
          {job.state === 'failed' && job.error && <span className="e2e-job-error">{translateServer(job.error)}</span>}
          {job.runnerName && <span>{job.runnerName}</span>}
          {took && <span>{took}</span>}
        </span>
        <span className="muted e2e-job-who">
          <Avatar user={who} size={18} />
          <span>{who?.name ?? t('Somebody')}</span>
          <span title={formatDateTime(job.createdAt)}>{timeAgo(job.createdAt)}</span>
        </span>
      </Link>
      <span className="e2e-job-actions">
        {job.runId !== null && (
          <Link href={runPath(project.key, job.runId)} className="e2e-more">
            {t('Open run')}
          </Link>
        )}
        {isActive(job) && canEdit(project) && !job.cancelRequested && (
          <Button size="sm" onClick={() => void cancel(job)}>
            {t('Cancel job')}
          </Button>
        )}
      </span>
    </div>
  );
}

/** The live jobs older than the first page's last finished one: only they can end up on an older page. */
function olderLive(running: E2eJob[], queued: E2eJob[], history: E2eJob[]): string {
  const boundary = history[HISTORY_PAGE - 1]?.id;

  return boundary === undefined ? '' : [...running, ...queued].map((job) => job.id).filter((id) => id < boundary).sort((a, b) => a - b).join(',');
}

function JobPages({ project, live, queued, history, runners }: {
  project: Project;
  /** The ids of the jobs under way or waiting that would land on an older page when they end. */
  live: string;
  queued: E2eJob[];
  history: E2eJob[];
  runners: Runner[] | undefined;
}) {
  const [requested, setRequested] = useState(1);
  // Older pages continue from the last finished job of the first page. They are dropped (to be
  // loaded again) when that job changes, or when a job older than it that was under way or waiting
  // ends, as it then belongs on them; the page shown stays. A newly queued job changes neither.
  const boundary = `${history[HISTORY_PAGE - 1]?.id ?? ''}|${live}`;
  const [loaded, setLoaded] = useState<{ after: string; jobs: E2eJob[]; hasNext: boolean }>();
  const older = loaded?.after === boundary ? loaded : undefined;
  const [busy, run] = useBusy();
  const finished = [...history.slice(0, HISTORY_PAGE), ...(older?.jobs ?? [])];
  const more = older ? older.hasNext : history.length > HISTORY_PAGE;
  const { page, pages, rows } = jobPage([...queued, ...finished], requested);

  async function next() {
    if (page === pages && more) {
      const cursor = finished[finished.length - 1].id;
      const batch = await panelJobs(project, cursor);
      setLoaded({ after: boundary, jobs: [...(older?.jobs ?? []), ...batch.slice(0, HISTORY_PAGE)], hasNext: batch.length > HISTORY_PAGE });
    }
    setRequested(page + 1);
  }

  return (
    <>
      {rows.map((job) => (
        <JobRow key={job.id} job={job} project={project} runners={runners} />
      ))}
      {(pages > 1 || more) && (
        <nav className="e2e-job-pages" aria-label={t('Test job pages')}>
          <Button size="sm" disabled={busy || page === 1} onClick={() => setRequested(page - 1)}>
            {t('Previous page')}
          </Button>
          <span aria-live="polite">
            {more ? t('Page {page}', { page }) : t('Page {page} of {pages}', { page, pages })}
          </span>
          <Button size="sm" disabled={busy || (page === pages && !more)} onClick={() => void run(next)}>
            {t('Next page')}
          </Button>
        </nav>
      )}
    </>
  );
}

export function JobsPanel({ project, jobs }: { project: Project; jobs: E2eJob[] }) {
  const runners = useTestRunners(project);
  const { running, queued, history } = jobList(jobs);

  if (!running.length && !queued.length && !history.length) {
    return null;
  }

  return (
    <section className="panel e2e-jobs" aria-label={t('Test jobs')}>
      <header className="panel-head">
        <h2>{t('Test jobs')}</h2>
        {running.length > 0 && <span className="tab-count">{t('{count} under way', { count: running.length })}</span>}
        {queued.length > 0 && <span className="tab-count">{t('{count} queued', { count: queued.length })}</span>}
      </header>
      {running.map((job) => (
        <JobRow key={job.id} job={job} project={project} runners={runners.data} />
      ))}
      <JobPages project={project} live={olderLive(running, queued, history)} queued={queued} history={history} runners={runners.data} />
    </section>
  );
}

// ---------- one job, live ----------

/** The steps a runner goes through, with the one it is at. */
export function Steps({ job }: { job: E2eJob }) {
  const steps = stepsOf(job);
  const at = steps.findIndex(([word]) => word === job.step);

  if (!isActive(job) || job.state === 'queued') {
    return null;
  }

  if (job.step !== null && at === -1) {
    return <p className="e2e-job-step-free">{job.step}</p>;
  }

  return (
    <ol className="e2e-steps-line" aria-label={t('What the runner is doing')}>
      {steps.map(([word, label], index) => (
        <li key={word} className={index < at ? 'e2e-step-done' : index === at ? 'e2e-step-now' : ''} aria-current={index === at ? 'step' : undefined}>
          {index < at ? <Icon name="check" size={12} /> : <span className="e2e-step-number">{index + 1}</span>}
          {t(label)}
        </li>
      ))}
    </ol>
  );
}

/**
 * The job's output. It follows the newest line while the reader is at the bottom, and stays
 * where it is once they scroll up to read.
 */
function Log({ detail, live }: { detail: E2eJobDetail; live: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  const [following, setFollowing] = useState(true);
  const newest = detail.log.at(-1)?.seq ?? 0;

  useLayoutEffect(() => {
    if (following && box.current) {
      box.current.scrollTop = box.current.scrollHeight;
    }
  }, [newest, following]);

  function onScroll(): void {
    const element = box.current;

    if (element) {
      setFollowing(element.scrollHeight - element.scrollTop - element.clientHeight < 24);
    }
  }

  return (
    <section className="panel e2e-log-panel">
      <header className="panel-head">
        <h2>{t('Output')}</h2>
        {live && (
          <span className={following ? 'e2e-live' : 'e2e-live e2e-live-off'}>
            <span className="e2e-live-dot" />
            {following ? t('following') : t('paused')}
          </span>
        )}
        <span className="filter-spacer" />
        {!following && (
          <Button size="sm" icon="chevronDown" onClick={() => setFollowing(true)}>
            {t('Newest lines')}
          </Button>
        )}
      </header>
      {detail.log.length === 0 ? (
        <p className="muted panel-empty">{live ? t('Nothing has been written yet.') : t('This job wrote nothing.')}</p>
      ) : (
        <div className="e2e-log" ref={box} onScroll={onScroll} role="log" aria-live="off" tabIndex={0}>
          {detail.logTruncated && <div className="e2e-log-cut">{t('Earlier lines are gone: only the newest {count} are kept.', { count: LOG_LINES_KEPT })}</div>}
          {detail.log.map((line) => (
            <div key={line.seq} className="e2e-log-line">
              <span className="e2e-log-seq">{line.seq}</span>
              <span className="e2e-log-text">{line.text}</span>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

export function useJob(id: number): Remote<E2eJobDetail> {
  // What has been read so far. Each announcement fetches only the lines after it.
  const held = useRef<E2eJobDetail | null>(null);

  return useRemote(
    async () => {
      const before = held.current?.job.id === id ? held.current : null;
      const after = before?.log.at(-1)?.seq ?? 0;
      const next = await api.get<E2eJobDetail>(`${BASE}/jobs/${id}${query({ after: after || null })}`);
      // Two fetches can overlap; a line is kept once.
      const known = held.current?.job.id === id ? held.current.log : [];
      const last = known.at(-1)?.seq ?? 0;
      const log = [...known, ...next.log.filter((line) => line.seq > last)];
      const merged = { job: next.job, log: log.slice(-LOG_LINES_KEPT), logTruncated: next.logTruncated || log.length > LOG_LINES_KEPT };

      held.current = merged;

      return merged;
    },
    [id],
    (event) => (event.kind === 'e2e.job' || event.kind === 'e2e.job.log') && event.payload.jobId === id,
  );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="e2e-fact">
      <dt>{label}</dt>
      <dd>{children}</dd>
    </div>
  );
}

/** One job: its state and step, its output as it comes, and how to stop it. */
export function JobView({ id }: { id: number }) {
  const project = useProject();
  const { userById } = useSession();
  const detail = useJob(id);
  const runners = useTestRunners(project);
  const back = (
    <Link href={`/p/${project.key}/tests`} className="e2e-back">
      <BackIcon size={14} />
      {t('Tests')}
    </Link>
  );

  if (!detail.data) {
    return (
      <div className="view e2e-view">
        {back}
        {detail.error ? <Empty icon="alert" title={detail.error} /> : <SkeletonDetail fields={5} lines={8} />}
      </div>
    );
  }

  const { job } = detail.data;
  const who = userById(job.requestedBy);
  const active = isActive(job);

  return (
    <div className="view e2e-view">
      <header className="view-head">
        <div className="e2e-head-title">
          {back}
          <h1>
            {jobTitle(job)} <JobStateTag job={job} />
          </h1>
        </div>
        <div className="view-head-side">
          {job.runId !== null && (
            <Button variant="primary" icon="check" onClick={() => navigate(runPath(project.key, job.runId ?? 0))}>
              {t('Open the results')}
            </Button>
          )}
          {active && canEdit(project) && (
            <Button icon="x" disabled={job.cancelRequested} onClick={() => void cancel(job)}>
              {job.cancelRequested ? t('Stopping…') : t('Cancel job')}
            </Button>
          )}
        </div>
      </header>

      {job.state === 'failed' && job.error && <ErrorNote message={translateServer(job.error)} />}
      {job.state === 'queued' && (
        <p className="e2e-hold">
          <Icon name="clock" size={14} />
          {job.onRunner === null ? t('The job waits for a runner to take it.') : <WaitsFor job={job} runners={runners.data} />}
        </p>
      )}
      {job.state === 'queued' && job.waitingReason !== null && (
        <p className="e2e-hold">
          <Icon name="alert" size={14} />
          {t('Its runner gave it back: {reason}', { reason: translateServer(job.waitingReason) })}
        </p>
      )}
      <Steps job={job} />

      <section className="panel e2e-job-facts">
        <dl>
          <Fact label={t('Repository')}>
            {job.repo === '' ? (
              <span className="muted">{t('None: team-hub’s own suite opens the app')}</span>
            ) : (
              <>
                <span className="mono">{job.repo}</span> <Origin branch={job.branch ?? job.ref} commit={job.commit} />
              </>
            )}
          </Fact>
          {job.filter && (
            <Fact label={t('Only these tests')}>
              <span className="mono">{job.filter}</span>
            </Fact>
          )}
          {job.goal && (
            <Fact label={t('Goal')}>
              <span className="e2e-job-goal">{job.goal}</span>
            </Fact>
          )}
          {job.appUrl && (
            <Fact label={t('App')}>
              <span className="mono">{job.appUrl}</span>
            </Fact>
          )}
          {job.session && (
            <Fact label={t('Signed in as')}>
              <span className="mono">{job.session}</span>
            </Fact>
          )}
          {job.maxSteps !== null && <Fact label={t('Steps')}>{job.maxSteps}</Fact>}
          {job.timeoutMs !== null && <Fact label={t('Time limit')}>{t(...timeLimitFact(job.timeoutMs, currentLanguage()))}</Fact>}
          {(job.kind === 'explore' || job.kind === 'scenarios' || job.kind === 'scenario-run') && (
            <Fact label={t('Model')}>{t(...modelFact(job))}</Fact>
          )}
          {job.kind !== 'list' && (
            <Fact label={t('Recording')}>
              {t('video: {video}', { video: job.video })} · {t('trace: {trace}', { trace: job.trace })}
            </Fact>
          )}
          <Fact label={t('Asked for by')}>
            <span className="e2e-job-who">
              <Avatar user={who} size={18} />
              <span className="e2e-job-name" title={who?.name}>
                {who?.name ?? t('Somebody')}
              </span>
              <span className="muted" title={formatDateTime(job.createdAt)}>
                {timeAgo(job.createdAt)}
              </span>
            </span>
          </Fact>
          {job.runnerName && <Fact label={t('Runner')}>{job.runnerName}</Fact>}
          {job.startedAt && (
            <Fact label={job.finishedAt ? t('Took') : t('Started')}>
              {job.finishedAt ? duration(Date.parse(job.finishedAt) - Date.parse(job.startedAt)) : <span title={formatDateTime(job.startedAt)}>{timeAgo(job.startedAt)}</span>}
            </Fact>
          )}
        </dl>
      </section>

      {job.kind === 'scenarios' && <ScenarioFacts jobId={job.id} projectId={project.id} projectKey={project.key} canEdit={canEdit(project)} />}

      <Log detail={detail.data} live={active} />
    </div>
  );
}
