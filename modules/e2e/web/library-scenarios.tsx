// Scenarios composed of the steps of a project's library (TEAM-84): the "Scenarios from steps" tab
// of the Tests page. A scenario is a name, a description and steps of the library in order (the
// login step with the test account it signs in as, the upload step with the test file it uploads),
// always in their latest version; its test is
// shown as team-hub writes it, a run goes to a runner in team-hub's own suite, and each run keeps
// the result of each step, linked to the run's report and player. A scenario may expect a result
// (TEAM-89): a test file the file the app offers for download is compared with, which each run shows.
import { useEffect, useMemo, useRef, useState, type FormEvent } from 'react';

import { api } from '@/api.ts';
import type { E2eLibrary } from '@/bindings/E2eLibrary.ts';
import type { E2eLibraryResultCheck } from '@/bindings/E2eLibraryResultCheck.ts';
import type { E2eLibraryRunStep } from '@/bindings/E2eLibraryRunStep.ts';
import type { E2eLibraryScenario } from '@/bindings/E2eLibraryScenario.ts';
import type { E2eLibraryScenarioCode } from '@/bindings/E2eLibraryScenarioCode.ts';
import type { E2eLibraryScenarioRun } from '@/bindings/E2eLibraryScenarioRun.ts';
import type { E2eLibraryScenarios } from '@/bindings/E2eLibraryScenarios.ts';
import type { E2eLibraryScenarioStarted } from '@/bindings/E2eLibraryScenarioStarted.ts';
import type { E2eLibraryStep } from '@/bindings/E2eLibraryStep.ts';
import type { E2eTestFileChoice } from '@/bindings/E2eTestFileChoice.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, ConfirmDialog, Dialog, Empty, ErrorNote, Field, SkeletonRows, StandingToast, Tag, nameShown, toast, useBusy } from '@/components/ui.tsx';
import { hereRunner } from '@/desktop.ts';
import { keepDraft, keptDraft } from '@/drafts.ts';
import { countOf, formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link } from '@/router.tsx';
import { useRemote, useSession } from '@/session.tsx';

import { RunnerLine, useTestRunners } from './jobs.tsx';
import { SecretText } from './library.tsx';
import { matchesSearch } from './library.ts';
import {
  RUN_STATE_TEXT,
  RUN_STATE_TONE,
  STEP_STATUS_TEXT,
  STEP_STATUS_TONE,
  VERDICT_TEXT,
  VERDICT_TONE,
  added,
  checkSummary,
  downloadAfterMove,
  downloadAfterRemoval,
  draftOf,
  draftProblems,
  inputOf,
  isChanged,
  knownAccount,
  knownTestFile,
  libraryEvent,
  missingSecrets,
  moved,
  passedOf,
  removed,
  scenarioRunners,
  scenarioVerdict,
  secretsInScenarioText,
  stepStatus,
  stepTitle,
  usesTestFiles,
  withAccount,
  withTestFile,
  type Draft,
} from './library-scenarios.ts';
import { BASE, artifactUrl, duration, jobPath, runPath, sessionPath } from './shared.tsx';
import { testFilePath } from './test-files.ts';

const scenariosPath = (projectKey: string) => `${BASE}/projects/${encodeURIComponent(projectKey)}/library/scenarios`;
const stepsPath = (projectKey: string) => `${BASE}/projects/${encodeURIComponent(projectKey)}/library/steps`;

/** The test the scenario becomes as it is saved, or why it cannot run. */
function CodePreview({ project, scenario }: { project: Project; scenario: E2eLibraryScenario }) {
  // Read again whenever the scenario or one of its steps changes.
  const versions = scenario.steps.map((step) => `${step.stepId}:${step.version}:${step.account ?? ''}:${step.testFileId ?? ''}`).join(',');
  const code = useRemote(() => api.get<E2eLibraryScenarioCode>(`${BASE}/library/scenarios/${scenario.id}/code`), [scenario.id, scenario.updatedAt, versions], libraryEvent(project.id));

  if (!code.data) {
    return code.error ? <ErrorNote message={code.error} /> : <SkeletonRows rows={3} />;
  }

  return (
    <section className="e2e-composer-code" aria-label={t('The test of the scenario')}>
      <strong>{t('The test of the scenario')}</strong>
      {code.data.problem !== null ? (
        <p className="e2e-hold">
          <Icon name="alert" size={14} />
          {translateServer(code.data.problem)}
        </p>
      ) : (
        <>
          <p className="muted">
            {code.data.secretNames.length > 0
              ? t('Secrets typed in without the model seeing them: {names}', { names: code.data.secretNames.join(', ') })
              : t('No secret of the project is typed in.')}
          </p>
          <pre className="e2e-code">{code.data.code}</pre>
        </>
      )}
    </section>
  );
}

/** Starts a run of the scenario on a runner that runs scenarios, any one or the one picked. */
function RunDialog({ project, scenario, onClose }: { project: Project; scenario: E2eLibraryScenario; onClose: () => void }) {
  const { user, userById } = useSession();
  const runners = useTestRunners(project);
  // Inside the desktop app the computer it runs on comes first, as in the other dialogs that send
  // a job: its runner takes only what is sent to it by default.
  const [onRunner, setOnRunner] = useState<string | null>(hereRunner);
  const [busy, run] = useBusy();
  const withFiles = usesTestFiles(scenario.steps);
  const { nameable, queueRuns } = scenarioRunners(runners.data ?? [], user.id, withFiles);
  const pinned = nameable.find((runner) => runner.id === onRunner) ?? null;
  const runnersKnown = runners.data !== undefined || runners.error !== null;

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      await api.post<E2eLibraryScenarioStarted>(`${BASE}/library/scenarios/${scenario.id}/runs`, { runner: pinned?.id ?? null });
      onClose();
    }, t('The scenario is waiting for a runner'));
  }

  return (
    <Dialog
      title={t('Run “{name}”', { name: scenario.name })}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" icon="play" type="submit" form="e2e-scenario-run-form" disabled={busy || !runnersKnown}>
            {t('Run the scenario')}
          </Button>
        </>
      }
    >
      <form id="e2e-scenario-run-form" className="form" onSubmit={submit}>
        <p className="muted">{t('A runner opens the project’s app in team-hub’s own suite and an AI agent carries out each step in order. The run records video and a trace.')}</p>
        <p className="e2e-hold">
          <Icon name="alert" size={14} />
          {t('The agent clicks freely and can change data: explore a test or staging copy, not production. The video is not masked.')}
        </p>
        <div className="e2e-where-pick" role="radiogroup" aria-label={t('Where it is carried out')}>
          <strong>{t('Where it is carried out')}</strong>
          {!runnersKnown && <SkeletonRows rows={2} />}
          <label className="e2e-where">
            <input type="radio" name="e2e-scenario-where" checked={!pinned} onChange={() => setOnRunner(null)} />
            <span>
              <strong>{t('Any runner that fits')}</strong>
              <span className="muted">{t('The first connected runner that runs scenarios for this project takes the job.')}</span>
            </span>
          </label>
          {nameable.map((runner) => (
            <label key={runner.id} className="e2e-where">
              <input type="radio" name="e2e-scenario-where" checked={pinned?.id === runner.id} onChange={() => setOnRunner(runner.id)} />
              <RunnerLine runner={runner} owner={userById(runner.userId)?.name} />
            </label>
          ))}
        </div>
        {!pinned && runners.data && !queueRuns && (
          <p className="e2e-hold">
            <Icon name="alert" size={14} />
            {withFiles
              ? t('No connected runner that takes jobs from the queue hands a scenario its test files: an up-to-date desktop app or runner does. The job waits until one connects.')
              : t('No connected runner that takes jobs from the queue runs scenarios: an up-to-date desktop app or runner does. The job waits until one connects.')}
          </p>
        )}
      </form>
    </Dialog>
  );
}

/** A step of a run, its title leading to the run's player (or its report, when the scenario's result is not there). */
function RunStepRow({ step, href }: { step: E2eLibraryRunStep; href: string | null }) {
  const status = stepStatus(step);

  return (
    <li className="e2e-scenario-run-step">
      <span className="e2e-explore-step-number">{step.position}</span>
      <Tag tone={STEP_STATUS_TONE[status]}>{t(STEP_STATUS_TEXT[status])}</Tag>
      {href ? (
        <Link href={href} className="e2e-scenario-run-step-title">
          {step.title}
        </Link>
      ) : (
        <span className="e2e-scenario-run-step-title">{step.title}</span>
      )}
      {step.testFile && (
        <span className="muted e2e-scenario-run-step-file" title={t('Test file')}>
          <Icon name="paperclip" size={12} /> {step.testFile}
        </span>
      )}
      {step.durationMs !== null && <span className="muted">{duration(step.durationMs)}</span>}
      {step.error && (
        <span className="e2e-scenario-run-step-error">
          {step.errorCode && <code>{step.errorCode}</code>} {step.error}
        </span>
      )}
    </li>
  );
}

/**
 * The check of a run against the scenario's expected file (TEAM-89): whether the file the app offered
 * matches it, what differs or why nothing was compared, and links to both files.
 */
export function ResultCheck({ check }: { check: E2eLibraryResultCheck }) {
  const { phrase, vars, tone } = checkSummary(check);

  return (
    <div className="e2e-scenario-run-check">
      <p className="e2e-scenario-run-check-head">
        <Tag tone={tone}>{t('Expected result')}</Tag>
        <span>{t(phrase, vars)}</span>
        {check.downloadArtifactId !== null && (
          <a className="e2e-more" href={artifactUrl(check.downloadArtifactId)} download>
            {t('Downloaded file')}
          </a>
        )}
        {check.expectedFileId !== null && (
          <a className="e2e-more" href={testFilePath(check.expectedFileId)} download={check.expectedName}>
            {t('Expected file')}
          </a>
        )}
      </p>
      {check.outcome !== 'matches' && check.differences.length > 0 && (
        <ul className="e2e-scenario-run-check-differences">
          {check.differences.map((difference, index) => (
            <li key={index}>{translateServer(difference)}</li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** The runs of the scenario, newest first, each step with how it went, linked to the run's report and player. */
function RunHistory({ project, scenario }: { project: Project; scenario: E2eLibraryScenario }) {
  const runs = useRemote(() => api.get<E2eLibraryScenarioRun[]>(`${BASE}/library/scenarios/${scenario.id}/runs`), [scenario.id], libraryEvent(project.id));

  if (!runs.data) {
    return runs.error ? <ErrorNote message={runs.error} /> : <SkeletonRows rows={3} />;
  }

  return (
    <section className="e2e-scenario-runs" aria-label={t('Runs of the scenario')}>
      <strong>{t('Runs of the scenario')}</strong>
      {runs.data.length === 0 ? (
        <p className="muted">{t('The scenario has not run yet.')}</p>
      ) : (
        <ol className="e2e-scenario-run-list">
          {runs.data.map((run) => (
            <RunRow key={run.jobId} project={project} run={run} />
          ))}
        </ol>
      )}
    </section>
  );
}

/** One run of the scenario: its state, its verdict, the check of its result, each step with how it went. */
export function RunRow({ project, run }: { project: Project; run: E2eLibraryScenarioRun }) {
  const { passed, total } = passedOf(run.steps);
  const verdict = scenarioVerdict(run);

  return (
    <li className="e2e-scenario-run">
      <header className="e2e-library-step-head">
        <Tag tone={RUN_STATE_TONE[run.state]}>{t(RUN_STATE_TEXT[run.state])}</Tag>
        {verdict !== null && <Tag tone={VERDICT_TONE[verdict]}>{t(VERDICT_TEXT[verdict])}</Tag>}
        <span className="muted" title={formatDateTime(run.createdAt)}>
          {[run.requestedBy && nameShown(run.requestedBy), run.onRunnerName ? t('on {name}', { name: run.onRunnerName }) : '', timeAgo(run.createdAt), t('{passed} of {steps} passed', { passed, steps: countOf(total, 'step', 'steps') })]
            .filter(Boolean)
            .join(' · ')}
        </span>
        <span className="e2e-library-step-actions">
          <Link href={jobPath(project.key, run.jobId)} className="e2e-more">
            {t('Job')}
          </Link>
          {run.runId !== null && (
            <Link href={runPath(project.key, run.runId)} className="e2e-more">
              {t('Report')}
            </Link>
          )}
          {run.resultId !== null && (
            <Link href={sessionPath(project.key, run.resultId)} className="e2e-more">
              {t('Player')}
            </Link>
          )}
        </span>
      </header>
      {run.error && <p className="e2e-library-warning">{translateServer(run.error)}</p>}
      {run.resultCheck && <ResultCheck check={run.resultCheck} />}
      <ol className="e2e-scenario-run-steps">
        {run.steps.map((step) => (
          <RunStepRow
            key={step.position}
            step={step}
            href={run.resultId !== null ? sessionPath(project.key, run.resultId) : run.runId !== null ? runPath(project.key, run.runId) : null}
          />
        ))}
      </ol>
    </li>
  );
}

/** Steps of the library to add to the scenario, found by a search. */
function StepPicker({ library, accounts, testFiles, onAdd }: { library: E2eLibraryStep[]; accounts: readonly string[]; testFiles: readonly E2eTestFileChoice[]; onAdd: (step: E2eLibraryStep) => void }) {
  const [search, setSearch] = useState('');
  const found = useMemo(() => library.filter((step) => matchesSearch(step, search)), [library, search]);

  return (
    <section className="e2e-composer-picker" aria-label={t('Add steps from the library')}>
      <header className="e2e-library-step-head">
        <strong>{t('Add steps from the library')}</strong>
        <input className="input e2e-library-search" type="search" value={search} placeholder={t('Search steps')} aria-label={t('Search steps')} onChange={(event) => setSearch(event.target.value)} />
      </header>
      {found.length === 0 ? (
        <p className="muted">{t('No step found')}</p>
      ) : (
        <ul className="e2e-composer-found">
          {found.map((step) => (
            <li key={step.id} className="e2e-composer-found-step">
              {step.kind === 'sign_in' && <Tag tone="purple">{t('login step')}</Tag>}
              {step.kind === 'upload' && <Tag tone="purple">{t('upload step')}</Tag>}
              <span className="e2e-library-step-title">{step.title}</span>
              <Button size="sm" icon="plus" disabled={(step.kind === 'sign_in' && accounts.length === 0) || (step.kind === 'upload' && testFiles.length === 0)} onClick={() => onAdd(step)}>
                {t('Add')}
              </Button>
            </li>
          ))}
        </ul>
      )}
      {accounts.length === 0 && <p className="muted">{t('The project has no test account to sign in as: a project administrator adds one in Project settings → Tests.')}</p>}
      {testFiles.length === 0 && <p className="muted">{t('The project has no test file to upload: add one in Project settings → Tests (Test files).')}</p>}
    </section>
  );
}

/** One scenario: its name, description and steps for those who edit it, its test, its runs. */
export function ScenarioEditor({ project, scenario, data, library, onDeleted }: { project: Project; scenario: E2eLibraryScenario; data: E2eLibraryScenarios; library: E2eLibraryStep[]; onDeleted: () => void }) {
  const saved = draftOf(scenario);
  const draftKey = `scenario:${scenario.id}`;
  const [kept] = useState(() => keptDraft<{ draft: Draft; began: Draft }>(draftKey));
  const [draft, setDraft] = useState<Draft>(kept?.draft ?? saved);
  const [running, setRunning] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [busy, run] = useBusy();
  // The step that downloaded the result was removed from the draft: the last step downloads it now.
  const [downloadLost, setDownloadLost] = useState(false);
  const { canEdit, accounts, secretNames } = data;
  const testFiles = data.testFiles ?? [];
  const changed = isChanged(draft, saved);
  const problems = draftProblems(draft, library, accounts, testFiles);
  const missing = missingSecrets(draft, library, secretNames);
  const written = secretsInScenarioText(draft);

  // What the draft began from: what the server held, or what was last sent to it from here.
  const began = useRef(kept?.began ?? saved);
  // Saved elsewhere while somebody edits it here: their draft stays, and they are told (TEAM-195).
  const [newer, setNewer] = useState(false);

  function startAgain(): void {
    began.current = saved;
    setDraft(saved);
    setDownloadLost(false);
    setNewer(false);
  }

  // This scenario saved, here or elsewhere: the draft starts again from it, unless there is something
  // of somebody's in it. A run or another scenario's change reads the list again, and leaves the draft as it is.
  const savedAt = `${scenario.id}:${scenario.updatedAt}`;
  useEffect(() => {
    if (!isChanged(draft, began.current)) {
      startAgain();
    } else if (isChanged(saved, began.current)) {
      setNewer(true);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [savedAt]);

  useEffect(() => {
    keepDraft(draftKey, isChanged(draft, began.current) ? { draft, began: began.current } : null);
  }, [draftKey, draft]);

  const setSteps = (steps: Draft['steps']) => setDraft({ ...draft, steps });
  const moveStep = (index: number, by: -1 | 1) => setDraft({ ...draft, steps: moved(draft.steps, index, by), downloadPosition: downloadAfterMove(draft.downloadPosition, index, by, draft.steps.length) });
  const removeStep = (index: number) => {
    const { position, lost } = downloadAfterRemoval(draft.expectedFileId == null ? null : draft.downloadPosition, index);

    setDraft({ ...draft, steps: removed(draft.steps, index), downloadPosition: position });
    setDownloadLost(downloadLost || lost);
  };
  const expected = draft.expectedFileId ?? null;

  function save(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      const before = began.current;
      began.current = draft;

      try {
        await api.put<E2eLibraryScenario>(`${BASE}/library/scenarios/${scenario.id}`, inputOf(draft));
      } catch (error) {
        began.current = before;
        throw error;
      }

      // Left for another page meanwhile, or changed again: only what was saved here is let go.
      if (keptDraft<{ draft: Draft }>(draftKey)?.draft === draft) {
        keepDraft(draftKey, null);
      }
    }, t('Scenario saved'));
  }

  return (
    <section className="panel e2e-composer" aria-label={scenario.name}>
      {newer && (
        <StandingToast
          text={t('“{name}” was saved elsewhere while you are editing it.', { name: scenario.name })}
          action={{ label: t('Discard mine, show it'), run: startAgain }}
          onClose={() => setNewer(false)}
        />
      )}
      <form className="form" onSubmit={save}>
        <Field label={t('Name')}>
          <input className="input" value={draft.name} maxLength={200} disabled={!canEdit} aria-label={t('Name')} onChange={(event) => setDraft({ ...draft, name: event.target.value })} />
        </Field>
        <Field label={t('Description')}>
          <textarea className="input" rows={2} value={draft.description} maxLength={2000} disabled={!canEdit} aria-label={t('Description')} onChange={(event) => setDraft({ ...draft, description: event.target.value })} />
        </Field>
        {written.length > 0 && (
          <p className="e2e-library-warning">
            {t('{names}: a secret is typed in only from the instruction of a step; in the name and description of a scenario it stays as written, for anyone who sees the project to read.', { names: written.map((name) => `{{${name}}}`).join(', ') })}
          </p>
        )}
        <strong>{t('Steps')}</strong>
        {draft.steps.length === 0 ? (
          <p className="muted">{t('No step yet: add steps from the library below.')}</p>
        ) : (
          <ol className="e2e-composer-steps">
            {draft.steps.map((step, index) => {
              const known = library.find((candidate) => candidate.id === step.stepId);
              // An account the project no longer has is shown as none picked, so picking any fires a change.
              const account = knownAccount(step.account, accounts);
              const file = knownTestFile(step.testFileId, testFiles);

              return (
                <li key={`${index}:${step.stepId}`} className="e2e-composer-step">
                  <header className="e2e-library-step-head">
                    <span className="e2e-explore-step-number">{index + 1}</span>
                    {known?.kind === 'sign_in' && <Tag tone="purple">{t('login step')}</Tag>}
                    {known?.kind === 'upload' && <Tag tone="purple">{t('upload step')}</Tag>}
                    <strong className="e2e-library-step-title">{known ? stepTitle(known.title, step.account, file?.name ?? null) : t('A step no longer in the library')}</strong>
                    {known?.kind === 'sign_in' && (
                      <select className="input e2e-composer-account" value={account ?? ''} disabled={!canEdit} aria-label={t('Test account of step {n}', { n: index + 1 })} onChange={(event) => setSteps(withAccount(draft.steps, index, event.target.value))}>
                        {account === null && <option value="">{t('Pick a test account')}</option>}
                        {accounts.map((name) => (
                          <option key={name} value={name}>
                            {name}
                          </option>
                        ))}
                      </select>
                    )}
                    {known?.kind === 'upload' && (
                      <select
                        className="input e2e-composer-file"
                        value={file?.id ?? ''}
                        disabled={!canEdit}
                        aria-label={t('Test file of step {n}', { n: index + 1 })}
                        onChange={(event) => setSteps(withTestFile(draft.steps, index, Number(event.target.value)))}
                      >
                        {file === null && <option value="">{t('Pick a test file')}</option>}
                        {testFiles.map((choice) => (
                          <option key={choice.id} value={choice.id}>
                            {choice.name}
                          </option>
                        ))}
                      </select>
                    )}
                    {canEdit && (
                      <span className="e2e-library-step-actions">
                        <Button size="sm" variant="ghost" icon="chevronUp" aria-label={t('Move step {n} up', { n: index + 1 })} disabled={index === 0} onClick={() => moveStep(index, -1)} />
                        <Button size="sm" variant="ghost" icon="chevronDown" aria-label={t('Move step {n} down', { n: index + 1 })} disabled={index === draft.steps.length - 1} onClick={() => moveStep(index, 1)} />
                        <Button size="sm" variant="ghost" icon="x" aria-label={t('Remove step {n}', { n: index + 1 })} onClick={() => removeStep(index)} />
                      </span>
                    )}
                  </header>
                  {known && (
                    <p className="muted">
                      <SecretText text={known.instruction} known={secretNames} />
                    </p>
                  )}
                </li>
              );
            })}
          </ol>
        )}
        <section className="e2e-composer-expected" aria-label={t('Expected result')}>
          <Field label={t('Expected file')}>
            <select
              className="input e2e-composer-file"
              value={expected ?? ''}
              disabled={!canEdit}
              aria-label={t('Expected file')}
              onChange={(event) => {
                const picked = event.target.value === '' ? null : Number(event.target.value);

                setDraft({ ...draft, expectedFileId: picked, downloadPosition: picked === null ? null : (draft.downloadPosition ?? null) });
              }}
            >
              <option value="">{t('No expected file')}</option>
              {testFiles.map((choice) => (
                <option key={choice.id} value={choice.id}>
                  {choice.name}
                </option>
              ))}
            </select>
          </Field>
          {expected !== null && (
            <Field label={t('Step that downloads the result')}>
              <select
                className="input e2e-composer-download"
                value={draft.downloadPosition ?? ''}
                disabled={!canEdit}
                aria-label={t('Step that downloads the result')}
                onChange={(event) => setDraft({ ...draft, downloadPosition: event.target.value === '' ? null : Number(event.target.value) })}
              >
                <option value="">{t('The last step')}</option>
                {draft.steps.map((step, index) => {
                  const known = library.find((candidate) => candidate.id === step.stepId);

                  return (
                    <option key={`${index}:${step.stepId}`} value={index + 1}>
                      {`${index + 1}. ${known ? stepTitle(known.title, step.account, knownTestFile(step.testFileId, testFiles)?.name ?? null) : t('A step no longer in the library')}`}
                    </option>
                  );
                })}
              </select>
            </Field>
          )}
          <p className="muted">
            {expected === null
              ? t('Pick a test file to check what the app offers for download against it.')
              : t('That step waits for the file the app offers for download; once the run ends, it is compared with the expected file by content: PDF by its pages, their text and the images they draw, images pixel by pixel, ZIP files by the files inside, anything else byte for byte.')}
          </p>
          {downloadLost && <p className="e2e-library-warning">{t('The step that downloaded the result was removed: the last step downloads it now.')}</p>}
        </section>
        {missing.length > 0 && (
          <p className="e2e-library-warning">{t('The project has no secret {names}: a scenario with it will not run until a project administrator adds it.', { names: missing.join(', ') })}</p>
        )}
        {problems.map(([phrase, vars]) => (
          <p key={`${phrase}:${JSON.stringify(vars)}`} className="e2e-library-warning">
            {t(phrase, vars)}
          </p>
        ))}
        {canEdit && (
          <div className="e2e-composer-actions">
            <Button variant="primary" type="submit" disabled={busy || !changed || problems.length > 0}>
              {t('Save')}
            </Button>
            <Button icon="play" disabled={busy || changed || !data.hasAppUrl || scenario.steps.length === 0} onClick={() => setRunning(true)}>
              {t('Run the scenario')}
            </Button>
            <Button variant="ghost" icon="trash" onClick={() => setDeleting(true)}>
              {t('Delete')}
            </Button>
            {changed && <span className="muted">{t('Save the scenario to run it as it is now.')}</span>}
            {!data.hasAppUrl && <span className="muted">{t('The project has no app to run a scenario on: a project administrator sets its address in Project settings → Tests.')}</span>}
          </div>
        )}
      </form>
      {canEdit && <StepPicker library={library} accounts={accounts} testFiles={testFiles} onAdd={(step) => setSteps(added(draft.steps, step, accounts, testFiles))} />}
      <CodePreview project={project} scenario={scenario} />
      <RunHistory project={project} scenario={scenario} />
      {running && <RunDialog project={project} scenario={scenario} onClose={() => setRunning(false)} />}
      {deleting && (
        <ConfirmDialog
          title={t('Delete “{name}”?', { name: scenario.name })}
          body={t('The scenario goes; its runs stay with their jobs and reports.')}
          confirm={t('Delete')}
          danger
          onConfirm={async () => {
            await api.del(`${BASE}/library/scenarios/${scenario.id}`);
            keepDraft(draftKey, null);
            setDeleting(false);
            onDeleted();
          }}
          onClose={() => setDeleting(false)}
        />
      )}
    </section>
  );
}

/** A new scenario, by its name: its steps are added once it is there. */
function NewScenarioDialog({ project, onCreated, onClose }: { project: Project; onCreated: (id: number) => void; onClose: () => void }) {
  const [name, setName] = useState('');
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      const scenario = await api.post<E2eLibraryScenario>(scenariosPath(project.key), { name, steps: [] });
      onCreated(scenario.id);
      onClose();
    });
  }

  return (
    <Dialog
      title={t('New scenario')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="e2e-new-scenario-form" disabled={busy || name.trim() === ''}>
            {t('Create')}
          </Button>
        </>
      }
    >
      <form id="e2e-new-scenario-form" className="form" onSubmit={submit}>
        <Field label={t('Name')}>
          <input className="input" value={name} maxLength={200} autoFocus aria-label={t('Name')} onChange={(event) => setName(event.target.value)} />
        </Field>
      </form>
    </Dialog>
  );
}

/** On a phone the scenario stands under the whole list, past the end of the screen. */
function showScenario(): void {
  if (window.matchMedia('(max-width: 760px)').matches) {
    requestAnimationFrame(() => document.querySelector('.e2e-composer')?.scrollIntoView({ behavior: 'smooth' }));
  }
}

/** The project's scenarios composed of the steps of its library, and the one picked. */
export function LibraryScenariosView({ project }: { project: Project }) {
  const live = libraryEvent(project.id);
  const scenarios = useRemote(() => api.get<E2eLibraryScenarios>(scenariosPath(project.key)), [project.key], live);
  const library = useRemote(() => api.get<E2eLibrary>(stepsPath(project.key)), [project.key], live);
  const [picked, setPicked] = useState<number | null>(null);
  const [creating, setCreating] = useState(false);
  // Created here, and not yet in the list: it is shown once it has come.
  const made = useRef<number | null>(null);
  // The first of the list is open until another is picked, and stays so when a newer one comes before it.
  const first = scenarios.data?.scenarios[0]?.id;

  useEffect(() => {
    if (picked === null && first !== undefined) {
      setPicked(first);
    }
  }, [picked, first]);

  useEffect(() => {
    if (scenarios.data?.scenarios.some((scenario) => scenario.id === made.current)) {
      made.current = null;
      showScenario();
    }
  }, [scenarios.data, picked]);

  if (!scenarios.data || !library.data) {
    const error = scenarios.error ?? library.error;

    return error ? <ErrorNote message={error} /> : <SkeletonRows rows={4} />;
  }

  const data = scenarios.data;
  const current = data.scenarios.find((scenario) => scenario.id === picked) ?? data.scenarios[0] ?? null;

  return (
    <div className="e2e-scenarios-lib">
      <section className="panel" aria-label={t('Scenarios from steps')}>
        <header className="panel-head">
          <h2>{t('Scenarios from steps')}</h2>
          <span className="tab-count">{data.scenarios.length}</span>
          {data.canEdit && (
            <Button size="sm" icon="plus" onClick={() => setCreating(true)}>
              {t('New scenario')}
            </Button>
          )}
        </header>
        <p className="muted panel-empty">{t('A scenario is made of steps of the library, each in its latest version, and runs on a runner in team-hub’s own suite: it never goes to the repository.')}</p>
        {data.scenarios.length === 0 ? (
          <Empty icon="list" title={t('No scenario yet')} />
        ) : (
          <ul className="e2e-scenarios-lib-list">
            {data.scenarios.map((scenario) => (
              <li key={scenario.id}>
                <button
                  type="button"
                  className={scenario.id === current?.id ? 'e2e-scenarios-lib-item e2e-scenarios-lib-item-on' : 'e2e-scenarios-lib-item'}
                  onClick={() => {
                    setPicked(scenario.id);
                    showScenario();
                  }}
                >
                  <strong>{scenario.name}</strong>
                  <span className="muted">
                    {[countOf(scenario.steps.length, 'step', 'steps'), scenario.lastRun ? t(RUN_STATE_TEXT[scenario.lastRun.state]) : t('not run yet')].join(' · ')}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>
      {current && <ScenarioEditor key={current.id} project={project} scenario={current} data={data} library={library.data.steps} onDeleted={() => setPicked(data.scenarios.find((other) => other.id !== current.id)?.id ?? null)} />}
      {creating && (
        <NewScenarioDialog
          project={project}
          onCreated={(id) => {
            made.current = id;
            setPicked(id);
            toast(t('Scenario created'));
          }}
          onClose={() => setCreating(false)}
        />
      )}
    </div>
  );
}
