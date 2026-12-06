// “Run tests”: first a branch of the project's repository, then the tests a runner finds on
// it (`e2e list` in every suite it finds, kept per commit), then the ones to run. The run is
// pinned to the commit the tests were found in, so a ticked `file:line` is the test that was
// ticked, and it is one job per suite (`docs/e2e-jobs.md` → "Listing a branch's tests",
// "Finding the suites").

import { useEffect, useMemo, useRef, useState, type FormEvent } from 'react';

import { api, query } from '@/api.ts';
import type { E2eBranch } from '@/bindings/E2eBranch.ts';
import type { E2eBranches } from '@/bindings/E2eBranches.ts';
import type { E2eCatalogState } from '@/bindings/E2eCatalogState.ts';
import type { E2eCatalogTest } from '@/bindings/E2eCatalogTest.ts';
import type { E2eJob } from '@/bindings/E2eJob.ts';
import type { E2eSettings } from '@/bindings/E2eSettings.ts';
import type { E2eTest } from '@/bindings/E2eTest.ts';
import type { Project } from '@/bindings/Project.ts';
import type { Runner } from '@/bindings/Runner.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, Dialog, ErrorNote, Field, Spinner, useBusy } from '@/components/ui.tsx';
import { hereRunner } from '@/desktop.ts';
import { formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link, navigate } from '@/router.tsx';
import { useRemote, useSession } from '@/session.tsx';

import { BranchPicker } from './branch-picker.tsx';
import { flowsOf, isSetup } from './flows.ts';
import { splitTitle } from './grouping.ts';
import { VIDEO_MODES, Steps, canEdit, cancel, isActive, useJob, useTestRunners } from './jobs.tsx';
import { TestPicker, type PickerTest } from './picker.tsx';
import { FILTER_MAX, jobsOf, suitesOf, type PlannedJobs } from './selection.ts';
import { BASE, jobPath } from './shared.tsx';

/** Lines of the listing's output shown while it works. */
const TAIL_LINES = 6;

/** What the tests are listed at: a branch picked from the list, or a ref typed by hand. */
type Target = { ref: string; sha: string | null };

/** A listed test as the picker shows it: its file and title tell it apart. */
export function listedTest(test: E2eCatalogTest): PickerTest {
  return {
    id: `${test.suite ?? ''}\u0000${test.file}\u0000${test.title}`,
    suite: test.suite,
    file: test.file,
    title: test.title,
    line: test.line,
    status: test.status,
    skipped: test.skipped,
  };
}

/** Whether a runner said it can list a branch's tests (a desktop app or runner from now on). */
function listsTests(runner: Runner): boolean {
  return runner.work.some((work) => work.module === 'e2e' && work.what.includes('test lists'));
}

function knownTest(test: E2eTest): PickerTest {
  return {
    id: String(test.id),
    file: test.file,
    title: test.title,
    line: test.line,
    status: test.status,
  };
}

function RunnerLine({ runner, owner }: { runner: Runner; owner: string | undefined }) {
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

/** What the jobs will run, as the picker or the typed filter says, or why they cannot start. */
function FilterLine({ typed, planned, bySuite }: { typed: boolean; planned: PlannedJobs; bySuite: boolean }) {
  if (planned.error === 'too-long') {
    return (
      <p className="e2e-hold">
        <Icon name="alert" size={14} />
        {t('Too many single tests: the filter would be longer than {max} characters. Tick whole files or modules instead.', { max: FILTER_MAX })}
      </p>
    );
  }

  if (planned.error === 'no-lines') {
    return (
      <p className="e2e-hold">
        <Icon name="alert" size={14} />
        {t('The ticked tests have no known line. Tick their whole file instead.')}
      </p>
    );
  }

  return (
    <>
      {planned.jobs.length > 1 && <p className="muted e2e-pick-filter">{t('One job per suite: {count} jobs.', { count: planned.jobs.length })}</p>}
      {planned.jobs.map((job) => (
        <p key={job.suite ?? ''} className="muted e2e-pick-filter">
          {bySuite && job.suite !== null && <code className="mono">{suiteName(job.suite)}</code>}
          {bySuite && job.suite !== null && ' '}
          {job.filter === null ? (
            t('The whole suite runs.')
          ) : (
            <>
              {typed ? t('Typed filter:') : t('Filter:')} <code className="mono">{job.filter}</code>
            </>
          )}
        </p>
      ))}
    </>
  );
}

/** A suite's folder as the dialog shows it: `.` for the repository's root. */
function suiteName(suite: string): string {
  return suite === '' ? '.' : suite;
}

/**
 * The tests of a target: asked for once (the kept list of its commit, or a list job), then
 * followed by the job's id as it works, so a job that failed is not asked for again.
 */
function useCatalog(project: Project, target: Target | null, onRunner: string | null, round: number) {
  // The job listing this target, once asked; -1 when the list was kept and no job was needed.
  const job = useRef<number | null>(null);
  const askedFor = useRef<string | null>(null);
  const lastRound = useRef(round);
  // The runner is part of what is asked: a list job waits for the runner it was sent to.
  const key = target ? `${target.ref}\u0000${target.sha ?? ''}\u0000${onRunner ?? ''}\u0000${round}` : '';

  return useRemote<E2eCatalogState | null>(
    async () => {
      if (!target) {
        return null;
      }

      if (askedFor.current === key && job.current !== null && job.current !== -1) {
        return api.get<E2eCatalogState>(`${BASE}/projects/${project.key}/catalog${query({ sha: target.sha, job: job.current, onRunner })}`);
      }

      // A job asked for before is left to its runner: somebody else may be waiting for it, and
      // the list it leaves is kept for the next time.

      // "Find again" lists the commit anew even when its list is kept.
      const fresh = round !== lastRound.current;

      askedFor.current = key;
      lastRound.current = round;
      job.current = null;

      const asked = await api.post<E2eCatalogState>(`${BASE}/projects/${project.key}/catalog`, { ref: target.ref, sha: target.sha, onRunner, fresh });

      if (askedFor.current === key) {
        job.current = asked.job?.id ?? -1;
      }

      return asked;
    },
    // A new target, another runner, or "find again", asks afresh.
    [key],
    (event) => (event.kind === 'e2e.job' || event.kind === 'e2e.job.log' || event.kind === 'e2e.catalog') && event.payload.jobId === job.current,
  );
}

/** The listing as it works: its steps and its last lines, and how to stop it. */
function Listing({ job, project }: { job: E2eJob; project: Project }) {
  const detail = useJob(job.id);
  const tail = detail.data?.log.slice(-TAIL_LINES) ?? [];
  const live = detail.data?.job ?? job;

  return (
    <div className="e2e-listing">
      <p className="e2e-hold">
        <Spinner />
        {live.state === 'queued' ? t('Waiting for a runner to list the tests…') : t('A runner is finding the tests on this branch…')}
        <Link href={jobPath(project.key, job.id)} className="e2e-more">
          {t('Open the job')}
        </Link>
        {isActive(live) && !live.cancelRequested && (
          <Button size="sm" onClick={() => void cancel(live)}>
            {t('Stop')}
          </Button>
        )}
      </p>
      <Steps job={live} />
      {tail.length > 0 && (
        <div className="e2e-log e2e-log-tail" role="log" aria-live="off">
          {tail.map((line) => (
            <div key={line.seq} className="e2e-log-line">
              <span className="e2e-log-text">{line.text}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function RunDialog({ project, settings, known, onClose }: { project: Project; settings: E2eSettings; known: E2eTest[]; onClose: () => void }) {
  const { user, userById } = useSession();
  const runners = useTestRunners(project);
  const branches = useRemote(() => api.get<E2eBranches>(`${BASE}/projects/${project.key}/branches`), [project.key]);
  const [branch, setBranch] = useState<E2eBranch | null>(null);
  const [typedRef, setTypedRef] = useState('');
  const [target, setTarget] = useState<Target | null>(null);
  const [round, setRound] = useState(0);
  const [filter, setFilter] = useState('');
  // The suite a typed filter is for, when the branch has more than one.
  const [typedSuite, setTypedSuite] = useState<string | null>(null);
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  // When the branch's tests cannot be found, the ones the reports know can still be ticked.
  const [useKnown, setUseKnown] = useState(false);
  const [video, setVideo] = useState<string>(settings.video);
  // A runner's id when the job is sent to that one; null leaves it to the queue. Inside the
  // desktop app the computer it runs on comes first, when it tests this project.
  const [onRunner, setOnRunner] = useState<string | null>(hereRunner);
  const [busy, run] = useBusy();
  const fits = runners.data ?? [];
  // Who can be named: one's own (connected or not: the job waits), and services that are there.
  const nameable = fits.filter((runner) => runner.userId === user.id || (!runner.interactive && runner.online));
  const pinned = nameable.find((runner) => runner.id === onRunner) ?? null;
  const takesQueue = fits.some((runner) => runner.online && runner.work.some((work) => work.module === 'e2e' && !work.pinnedOnly));
  // Whether the tests can be listed where the job goes: the runner named, or one the queue has.
  // A runner from before list jobs never takes one, so none is asked for there.
  const canList = pinned ? listsTests(pinned) : fits.some((runner) => listsTests(runner) && runner.work.some((work) => work.module === 'e2e' && !work.pinnedOnly));
  const runnersKnown = runners.data !== undefined;
  // Asked once the runners are known, so the job goes where the dialog says it goes.
  const catalog = useCatalog(project, (runnersKnown && canList) || runners.error ? target : null, pinned?.id ?? null, round);
  const cannotList = runnersKnown && !canList && !runners.error;
  const found = catalog.data?.catalog ?? null;
  const listing = catalog.data?.job ?? null;
  const listFailed = found === null && listing !== null && !isActive(listing);

  // The branch picked first: the settings' ref when the repository has it, else the default one.
  const list = branches.data;
  const initial = list?.available ? (list.branches.find((entry) => entry.name === settings.ref) ?? list.branches[0] ?? null) : null;
  const shownBranch = branch ?? initial;

  // The first branch's tests are found as soon as the branches are known.
  useEffect(() => {
    if (initial && target === null) {
      setTarget({ ref: initial.name, sha: initial.sha });
    }
  }, [initial, target]);

  function pickBranch(next: E2eBranch): void {
    setBranch(next);
    setChosen(new Set());
    setUseKnown(false);
    setTarget({ ref: next.name, sha: next.sha });
  }

  function findTyped(): void {
    const ref = typedRef.trim() || settings.ref;

    setChosen(new Set());
    setUseKnown(false);
    setTarget({ ref, sha: null });
  }

  // Setups are not ticked: the runner runs the ones the ticked tests need.
  const tests: PickerTest[] = useMemo(() => {
    if (found && !useKnown) {
      return found.tests.filter((test) => !test.setup).map(listedTest);
    }

    return useKnown ? flowsOf(known).map((flow) => knownTest(flow.test)) : [];
  }, [found, useKnown, known]);
  const setups = found && !useKnown ? found.tests.filter((test) => test.setup).map((test) => test.title) : known.filter((test) => isSetup(test.file)).map((test) => test.title);
  const typed = filter.trim() !== '';
  // The suites the tests were found in: a test's file is relative to its suite's folder.
  const suites = found && !useKnown ? suitesOf(tests.map((test) => ({ suite: test.suite ?? null }))) : [];
  const named = suites.filter((suite): suite is string => suite !== null);
  const bySuite = named.length > 1;
  const typedFor = typedSuite !== null && named.includes(typedSuite) ? typedSuite : (named[0] ?? null);
  // A typed filter wins over the ticked tests; the server still checks it as it always has.
  const planned: PlannedJobs = typed
    ? { jobs: [{ suite: typedFor, filter: filter.trim() }], error: null }
    : jobsOf(
        tests.map((test) => ({ ...test, suite: test.suite ?? null })),
        chosen,
      );
  // Without a list (no runner can make one, or none is there yet) the whole suite, the tests the
  // reports know, or a typed filter still run.
  const waitsForLister = catalog.data !== null && catalog.data !== undefined && !catalog.data.runnerReady && listing?.state === 'queued';
  const ready = target !== null && (found !== null || listFailed || useKnown || typed || cannotList || waitsForLister);

  function submit(event: FormEvent): void {
    event.preventDefault();

    if (planned.error || !target) {
      return;
    }

    // The run is at the commit the tests were found in; the branch is its name.
    const ref = found?.commit ?? target.sha ?? target.ref;

    void run(async () => {
      const started: E2eJob[] = [];

      // One job per suite: a job runs in one suite's folder.
      for (const job of planned.jobs) {
        started.push(
          await api.post<E2eJob>(`${BASE}/projects/${project.key}/jobs`, {
            ref,
            branch: ref === target.ref ? null : target.ref,
            filter: job.filter,
            suite: job.suite,
            video,
            onRunner: pinned?.id ?? null,
          }),
        );
      }
      onClose();
      navigate(started.length === 1 ? jobPath(project.key, started[0].id) : `/p/${project.key}/tests`);
    });
  }

  return (
    <Dialog
      title={t('Run tests')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" icon="play" type="submit" form="e2e-run-form" disabled={busy || !ready || planned.error !== null}>
            {t('Run tests')}
          </Button>
        </>
      }
    >
      <form id="e2e-run-form" className="form" onSubmit={submit}>
        <p className="muted">{t('Pick a branch of {repo}: a runner finds its tests, you tick the ones to run.', { repo: settings.repo ?? settings.projectRepo ?? '' })}</p>

        <div className="e2e-pick-field">
          <strong>{t('1. Branch')}</strong>
          {!list && !branches.error && <Spinner />}
          {branches.error && <ErrorNote message={branches.error} />}
          {list?.available && <BranchPicker branches={list.branches} defaultBranch={list.defaultBranch} value={shownBranch} onChange={pickBranch} truncated={list.truncated} />}
          {list && !list.available && (
            <>
              {list.reason && <p className="muted e2e-pick-filter">{translateServer(list.reason)}</p>}
              <Field label={t('Branch, tag or commit')}>
                <span className="e2e-typed-ref">
                  <input
                    className="input input-mono"
                    value={typedRef}
                    placeholder={settings.ref}
                    onChange={(event) => setTypedRef(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter') {
                        event.preventDefault();
                        findTyped();
                      }
                    }}
                  />
                  <Button onClick={findTyped}>{t('Find tests')}</Button>
                </span>
              </Field>
            </>
          )}
        </div>

        <div className="e2e-pick-field">
          <strong>{target ? t('2. Tests on {ref}', { ref: target.ref }) : t('2. Tests')}</strong>
          {target === null && <p className="muted e2e-pick-none">{t('Pick a branch to find its tests.')}</p>}
          {target !== null && cannotList && (
            <p className="e2e-hold">
              <Icon name="alert" size={14} />
              {pinned
                ? t('{name} cannot list tests: it is from an older desktop app or runner. Run the whole suite, tick from the tests the reports know, or update it.', { name: pinned.name })
                : t('No runner that takes jobs from the queue can list tests: they are from an older desktop app or runner. Run the whole suite, or tick from the tests the reports know.')}
            </p>
          )}
          {target !== null && cannotList && known.length > 0 && !useKnown && (
            <p className="muted e2e-pick-filter">
              <Button size="sm" onClick={() => setUseKnown(true)}>
                {t('Tick from the tests the reports know')}
              </Button>
            </p>
          )}
          {target !== null && !cannotList && !catalog.data && !catalog.error && <Spinner />}
          {catalog.error && <ErrorNote message={catalog.error} />}
          {listing && isActive(listing) && !found && (
            <>
              <Listing job={listing} project={project} />
              {waitsForLister && (
                <p className="e2e-hold">
                  <Icon name="alert" size={14} />
                  {t('No connected runner can list tests for this project: an up-to-date desktop app or runner can. The job waits for one; meanwhile the whole suite can run.')}
                </p>
              )}
              {waitsForLister && known.length > 0 && !useKnown && (
                <p className="muted e2e-pick-filter">
                  <Button size="sm" onClick={() => setUseKnown(true)}>
                    {t('Tick from the tests the reports know')}
                  </Button>
                </p>
              )}
            </>
          )}
          {listFailed && listing && (
            <>
              <ErrorNote message={listing.error ? translateServer(listing.error) : t('The tests could not be listed.')} />
              <p className="muted e2e-pick-filter">
                <Button size="sm" onClick={() => setRound((count) => count + 1)}>
                  {t('Try again')}
                </Button>{' '}
                {known.length > 0 && !useKnown && (
                  <Button size="sm" onClick={() => setUseKnown(true)}>
                    {t('Tick from the tests the reports know')}
                  </Button>
                )}
              </p>
            </>
          )}
          {found && !useKnown && (
            <p className="muted e2e-pick-filter" title={formatDateTime(found.listedAt)}>
              {t('{count} tests found in {commit}, {when}.', {
                count: tests.length,
                commit: found.commit.slice(0, 7),
                when: timeAgo(found.listedAt),
              })}{' '}
              <button type="button" className="link-button" onClick={() => setRound((count) => count + 1)}>
                {t('Find again')}
              </button>
            </p>
          )}
          {useKnown && <p className="muted e2e-pick-filter">{t('These are the tests the latest reports know, on any branch: some may not be on this one.')}</p>}
          {(found !== null || useKnown) && (
            <>
              {bySuite ? (
                named.map((suite) => (
                  <div key={suite} className="e2e-pick-suite">
                    <p className="e2e-pick-suite-name">
                      <Icon name="folder" size={14} /> <code className="mono">{suiteName(suite)}</code>
                    </p>
                    <TestPicker tests={tests.filter((test) => test.suite === suite)} picked={chosen} onChange={setChosen} disabled={typed} empty={t('No tests were found on this branch.')} />
                  </div>
                ))
              ) : (
                <TestPicker tests={tests} picked={chosen} onChange={setChosen} disabled={typed} empty={t('No tests were found on this branch.')} />
              )}
              {setups.length > 0 && (
                <p className="muted e2e-pick-filter">
                  {t('{setups} runs by itself before the tests that need it.', {
                    setups: setups.map((setup) => splitTitle(setup).own).join(', '),
                  })}
                </p>
              )}
              {typed && tests.length > 0 && <p className="muted e2e-pick-filter">{t('The typed filter is used instead of the ticked tests.')}</p>}
            </>
          )}
          <details className="e2e-pick-advanced" open={listFailed && !useKnown}>
            <summary>{t('Type a filter (advanced)')}</summary>
            <Field label={t('Filter')} hint={t('Test files, folders, file:line, or a --grep pattern. Leave empty to run the whole suite.')}>
              <input className="input input-mono" value={filter} placeholder="tests/checkout.e2e.ts" onChange={(event) => setFilter(event.target.value)} />
            </Field>
            {bySuite && (
              <Field label={t('Suite')} hint={t('The filter is for the tests of one suite: its paths are relative to the suite’s folder.')}>
                <select className="input" value={typedFor ?? ''} onChange={(event) => setTypedSuite(event.target.value)}>
                  {named.map((suite) => (
                    <option key={suite} value={suite}>
                      {suiteName(suite)}
                    </option>
                  ))}
                </select>
              </Field>
            )}
          </details>
          {ready && <FilterLine typed={typed} planned={planned} bySuite={bySuite} />}
        </div>

        <Field label={t('Video')}>
          <select className="input" value={video} onChange={(event) => setVideo(event.target.value)}>
            {VIDEO_MODES.map(([mode, label]) => (
              <option key={mode} value={mode}>
                {t(label)}
              </option>
            ))}
          </select>
        </Field>
        <div className="e2e-where-pick" role="radiogroup" aria-label={t('Where it is carried out')}>
          <strong>{t('Where it is carried out')}</strong>
          {!runners.data && !runners.error && <Spinner />}
          <label className="e2e-where">
            <input type="radio" name="e2e-where" checked={!pinned} onChange={() => setOnRunner(null)} />
            <span>
              <strong>{t('Any runner that fits')}</strong>
              <span className="muted">{t('The first connected runner that tests this project takes the job.')}</span>
            </span>
          </label>
          {nameable.map((runner) => (
            <label key={runner.id} className="e2e-where">
              <input type="radio" name="e2e-where" checked={pinned?.id === runner.id} onChange={() => setOnRunner(runner.id)} />
              <RunnerLine runner={runner} owner={userById(runner.userId)?.name} />
            </label>
          ))}
        </div>
        {!pinned && runners.data && !takesQueue && (
          <p className="e2e-hold">
            <Icon name="alert" size={14} />
            {t('No runner that takes jobs from the queue is connected right now. The job waits until one connects.')}
          </p>
        )}
        {pinned?.shared && <p className="muted e2e-where-note">{t('A shared runner checks the repository out with your own GitHub token; store it under Settings → My keys.')}</p>}
        {pinned && !pinned.online && (
          <p className="e2e-hold">
            <Icon name="alert" size={14} />
            {t('{name} is not connected right now. The job waits for it.', {
              name: pinned.name,
            })}
          </p>
        )}
      </form>
    </Dialog>
  );
}

/** The button that starts a job, with why it cannot when the project names no repository. */
export function RunTestsButton({ project, settings, tests }: { project: Project; settings: E2eSettings | undefined; tests: E2eTest[] }) {
  const [open, setOpen] = useState(false);

  if (!canEdit(project) || !settings) {
    return null;
  }

  const missing = settings.repo === null && settings.projectRepo === null;

  return (
    <span className="e2e-run-tests">
      {missing && (
        <span className="muted e2e-run-tests-why">
          {t('No repository is set for this project’s tests.')}{' '}
          {project.role === 'admin' ? <Link href={`/p/${project.key}/settings/e2e`}>{t('Set it up')}</Link> : t('A project administrator sets it in the project’s settings.')}
        </span>
      )}
      <Button variant="primary" icon="play" disabled={missing} title={missing ? t('No repository is set for this project’s tests.') : undefined} onClick={() => setOpen(true)}>
        {t('Run tests')}
      </Button>
      {open && <RunDialog project={project} settings={settings} known={tests} onClose={() => setOpen(false)} />}
    </span>
  );
}
