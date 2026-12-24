// Scenarios from an exploration (TEAM-30) on its report: "Create scenarios" opens a dialog that picks
// the steps and findings to make tests of, the folder they go into, and shows the code before a
// runner verifies it; each scenarios job of the exploration then shows how its tests verified and
// the pull request of those that did. The job's page says the same (`ScenarioFacts`).
import { useEffect, useState, type FormEvent } from 'react';

import { api, errorMessage } from '@/api.ts';
import type { E2eRun } from '@/bindings/E2eRun.ts';
import type { E2eRunScenarios } from '@/bindings/E2eRunScenarios.ts';
import type { E2eScenarioJob } from '@/bindings/E2eScenarioJob.ts';
import type { E2eScenarioPreview } from '@/bindings/E2eScenarioPreview.ts';
import type { E2eScenarioTest } from '@/bindings/E2eScenarioTest.ts';
import type { Project } from '@/bindings/Project.ts';
import type { Runner } from '@/bindings/Runner.ts';
import { Button, Dialog, ErrorNote, Field, Tag, toast, useBusy } from '@/components/ui.tsx';
import { hereRunner } from '@/desktop.ts';
import { countOf, t } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link } from '@/router.tsx';
import { useRemote, useSession } from '@/session.tsx';

import { KIND_TEXT, toggled, type ExplorationReport } from './exploration.ts';
import { CLAUDE_MODELS, ModelSourceFields, claudeModelProblem, claudeVerifies, type ModelSource } from './explore-dialog.tsx';
import { useTestRunners } from './jobs.tsx';
import {
  VERDICT_TEXT,
  VERDICT_TONE,
  choiceCount,
  claudeVerifyPayload,
  defaultChoice,
  scenarioRequest,
  scenarioSources,
  scenarioState,
  toggledStep,
  type ScenarioChoice,
} from './scenarios.ts';
import { BASE, jobPath, runPath } from './shared.tsx';

/** One test made from the exploration: what it checks, its title, and how its verification went. */
export function ScenarioTestRow({ test }: { test: E2eScenarioTest }) {
  return (
    <li className="e2e-scenario-test">
      <Tag tone={test.kind === 'repro' ? 'red' : 'blue'}>{test.kind === 'repro' ? t('repro test') : t('regression test')}</Tag>
      <span className="e2e-scenario-title">{test.title}</span>
      <Tag tone={VERDICT_TONE[test.verdict]}>{t(VERDICT_TEXT[test.verdict])}</Tag>
      {test.reason && <span className="muted e2e-scenario-reason">{translateServer(test.reason)}</span>}
    </li>
  );
}

/** Opens the pull request of scenarios job `jobId` again, after it failed (`POST /jobs/{id}/scenarios/pull-request`). */
export function openPullRequestAgain(jobId: number): Promise<E2eScenarioJob> {
  return api.post<E2eScenarioJob>(`${BASE}/jobs/${jobId}/scenarios/pull-request`, {});
}

/**
 * A scenarios job: where it is, its tests, and its pull request or why there is none. On the job's
 * own page (`onJobPage`), which shows its error already, neither the error nor a link to the page.
 * Those who edit the project (`canEdit`) can open a pull request that failed again, beside why it
 * failed, unless the attempt may have opened it after all (`pullRequestRetry`). Its pages hear of
 * what comes of it.
 */
export function ScenarioJobCard({ scenarios, projectKey, onJobPage = false, canEdit = false }: { scenarios: E2eScenarioJob; projectKey: string; onJobPage?: boolean; canEdit?: boolean }) {
  const [text, vars] = scenarioState(scenarios);
  const [busy, run] = useBusy();

  function openAgain(): void {
    // A refusal is toasted (`useBusy`); what comes of it reaches the page as the job changes.
    void run(() => openPullRequestAgain(scenarios.job.id));
  }

  return (
    <li className="e2e-scenario-job">
      <header className="e2e-scenario-head">
        {!onJobPage && <Link href={jobPath(projectKey, scenarios.job.id)}>{t('Scenarios #{id}', { id: scenarios.job.id })}</Link>}
        <span>{t(text, vars)}</span>
        {scenarios.pullRequestUrl && (
          <a href={scenarios.pullRequestUrl} target="_blank" rel="noreferrer">
            {t('Open the pull request')}
          </a>
        )}
      </header>
      {!onJobPage && scenarios.job.state === 'failed' && scenarios.job.error && <ErrorNote message={translateServer(scenarios.job.error)} />}
      {/* "None verified" says it already. */}
      {scenarios.pullRequestError && scenarios.pullRequestState !== 'opened' && scenarios.pullRequestState !== 'none' && (
        <p className="muted e2e-scenario-pr-error">
          {translateServer(scenarios.pullRequestError)}
          {canEdit && scenarios.pullRequestRetry && (
            <Button size="sm" icon="refresh" disabled={busy} onClick={openAgain}>
              {t('Open the pull request again')}
            </Button>
          )}
        </p>
      )}
      <ul className="e2e-scenario-tests">
        {scenarios.tests.map((test) => (
          <ScenarioTestRow key={`${test.file}\n${test.title}`} test={test} />
        ))}
      </ul>
    </li>
  );
}

/** The files a choice becomes, as team-hub writes them, before anything starts. */
function PreviewFiles({ preview }: { preview: E2eScenarioPreview }) {
  return (
    <div className="e2e-scenario-preview">
      {preview.files.map((file) => (
        <figure key={file.path}>
          <figcaption className="mono">{file.path}</figcaption>
          <pre className="e2e-scenario-code">{file.content}</pre>
        </figure>
      ))}
    </div>
  );
}

/**
 * Picks what to make tests of (the steps that worked, the findings) and the folder of the suite they
 * go into, shows the code, and starts the job that verifies it. Its ticks are its own: the findings'
 * ticks on the report are for "Create issues".
 */
export function ScenariosDialog({
  run,
  report,
  defaultFolder,
  project,
  onClose,
}: {
  run: E2eRun;
  report: ExplorationReport;
  defaultFolder: string;
  project: Project;
  onClose: () => void;
}) {
  const { user } = useSession();
  const { steps, findings } = scenarioSources(report);
  const [choice, setChoice] = useState<ScenarioChoice>(() => defaultChoice(report));
  const [folder, setFolder] = useState(defaultFolder);
  const [preview, setPreview] = useState<E2eScenarioPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [busy, start] = useBusy();
  const count = choiceCount(choice);
  // On the person's own Claude subscription instead of the organization's key (TEAM-163): offered, as
  // for an exploration, when one of their desktop apps verifies on it; this computer's first.
  const runners = useTestRunners(project);
  const verifiers = claudeVerifiers(runners.data ?? [], user.id);
  const [source, setSource] = useState<ModelSource>('org');
  const [claudeModel, setClaudeModel] = useState('');
  const [picked, setPicked] = useState<string | null>(null);
  const verifier = verifiers.find((runner) => runner.id === picked) ?? verifiers[0] ?? null;
  const onClaude = verifier !== null && source === 'claude-login';
  const modelIssue = onClaude ? claudeModelProblem(claudeModel) : null;

  // The code follows the choice, a moment after the last change.
  useEffect(() => {
    if (count === 0) {
      setPreview(null);
      setPreviewError(null);

      return;
    }

    let current = true;
    const timer = window.setTimeout(() => {
      api
        .post<E2eScenarioPreview>(`${BASE}/runs/${run.id}/scenarios/preview`, scenarioRequest(choice, folder))
        .then((loaded) => current && (setPreview(loaded), setPreviewError(null)))
        .catch((error: unknown) => current && (setPreview(null), setPreviewError(errorMessage(error))));
    }, 300);

    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [choice, folder, count, run.id]);

  function submit(event: FormEvent) {
    event.preventDefault();

    void start(async () => {
      await api.post<E2eScenarioJob>(`${BASE}/runs/${run.id}/scenarios`, {
        ...scenarioRequest(choice, folder),
        ...claudeVerifyPayload(onClaude ? verifier.id : null, claudeModel, CLAUDE_MODELS[0]),
      });
      toast(
        count === 1
          ? t('A runner verifies the test; the pull request opens if it verifies.')
          : t('A runner verifies the {count} tests; the pull request opens with those that verify.', { count }),
      );
      onClose();
    });
  }

  return (
    <Dialog
      title={t('Create scenarios')}
      wide
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" icon="play" type="submit" form="e2e-scenarios-form" disabled={busy || count === 0 || previewError !== null || modelIssue !== null}>
            {t('Verify {tests}', { tests: countOf(count, 'test', 'tests') })}
          </Button>
        </>
      }
    >
      <form id="e2e-scenarios-form" className="form" onSubmit={submit}>
        <p className="muted">
          {t(
            'Each step that worked becomes a regression test, each finding a repro test tagged bugbash, which fails until the finding is fixed. A runner runs them once: a regression test has to pass, a repro test to fail on its assertion. The pull request holds only the tests that did.',
          )}
        </p>
        {steps.length > 0 && (
          <fieldset className="e2e-scenario-pick">
            <legend>{t('Regression tests from the steps that worked')}</legend>
            {steps.map((step) => (
              <label key={step.index} className="e2e-scenario-option">
                <input
                  type="checkbox"
                  checked={choice.steps.has(step.index)}
                  onChange={() => setChoice((earlier) => ({ ...earlier, steps: toggledStep(earlier.steps, step.index) }))}
                />
                <span>{step.title || t('Step {index}', { index: step.index })}</span>
              </label>
            ))}
          </fieldset>
        )}
        {findings.length > 0 && (
          <fieldset className="e2e-scenario-pick">
            <legend>{t('Repro tests from the findings')}</legend>
            {findings.map((finding) => (
              <label key={finding.key} className="e2e-scenario-option">
                <input type="checkbox" checked={choice.findings.has(finding.key)} onChange={() => setChoice((earlier) => ({ ...earlier, findings: toggled(earlier.findings, finding.key) }))} />
                <Tag tone={finding.kind === 'issue' ? 'red' : 'amber'}>{t(KIND_TEXT[finding.kind])}</Tag>
                <span>{finding.title || t('Finding of an exploration')}</span>
              </label>
            ))}
          </fieldset>
        )}
        <Field label={t('Folder of the suite')} hint={t('Where the files go, inside the suite’s folder; the suite’s config has to find tests there.')}>
          <input className="input mono" value={folder} placeholder={t('the suite’s own folder')} aria-label={t('Folder of the suite')} onChange={(event) => setFolder(event.target.value)} />
        </Field>
        {verifiers.length > 0 && (
          <ModelSourceFields codex={false} claude source={onClaude ? 'claude-login' : 'org'} model={claudeModel} onSource={setSource} onModel={setClaudeModel} verifying />
        )}
        {onClaude && verifiers.length > 1 && (
          <Field label={t('Where they are verified')}>
            <select className="input" value={verifier.id} aria-label={t('Where they are verified')} onChange={(event) => setPicked(event.target.value)}>
              {verifiers.map((runner) => (
                <option key={runner.id} value={runner.id}>
                  {runner.name}
                </option>
              ))}
            </select>
          </Field>
        )}
        {previewError && <ErrorNote message={translateServer(previewError)} />}
        {preview && <PreviewFiles preview={preview} />}
      </form>
    </Dialog>
  );
}

/**
 * The person's own desktop apps that verify on their Claude subscription (TEAM-163), the computer this
 * page runs on first.
 */
export function claudeVerifiers(runners: Runner[], userId: number, here: string | null = hereRunner()): Runner[] {
  const own = runners.filter((runner) => claudeVerifies(runner, userId));

  return [...own.filter((runner) => runner.id === here), ...own.filter((runner) => runner.id !== here)];
}

/** Why no scenarios can be made: they go to the project's repository as a pull request, and it has none. */
export function noRepositoryHint(): string {
  return t('Scenarios go to the project’s repository as a pull request, and it has none: a project administrator sets it in the project’s test settings.');
}

/** The scenarios of an exploration on its report: "Create scenarios" for editors, and each job made. */
export function ScenariosPanel({ run, report, project, canEdit }: { run: E2eRun; report: ExplorationReport; project: Project; canEdit: boolean }) {
  const scenarios = useRemote(
    () => api.get<E2eRunScenarios>(`${BASE}/runs/${run.id}/scenarios`),
    [run.id],
    (event) => event.projectId === project.id && event.kind === 'e2e.job',
  );
  const [open, setOpen] = useState(false);
  const offered = choiceCount(defaultChoice(report));
  const sources = scenarioSources(report);
  const jobs = scenarios.data?.jobs ?? [];

  if (sources.steps.length + sources.findings.length === 0 && jobs.length === 0) {
    return null;
  }

  return (
    <section className="panel" aria-label={t('Scenarios')}>
      <header className="panel-head">
        <h2>{t('Scenarios')}</h2>
        <span className="tab-count">{jobs.length}</span>
        {canEdit && sources.steps.length + sources.findings.length > 0 && scenarios.data && (
          <Button size="sm" icon="plus" disabled={!scenarios.data.hasRepository} title={scenarios.data.hasRepository ? undefined : noRepositoryHint()} onClick={() => setOpen(true)}>
            {t('Create scenarios ({count})', { count: offered })}
          </Button>
        )}
      </header>
      {canEdit && scenarios.data && !scenarios.data.hasRepository && <p className="muted panel-empty">{noRepositoryHint()}</p>}
      {scenarios.error && <ErrorNote message={scenarios.error} />}
      {jobs.length === 0 ? (
        <p className="muted panel-empty">{t('The steps that worked and the findings can become e2e tests, verified on a runner and proposed as a pull request.')}</p>
      ) : (
        <ol className="e2e-scenario-jobs">
          {jobs.map((job) => (
            <ScenarioJobCard key={job.job.id} scenarios={job} projectKey={project.key} canEdit={canEdit} />
          ))}
        </ol>
      )}
      {open && scenarios.data && <ScenariosDialog run={run} report={report} defaultFolder={scenarios.data.defaultFolder} project={project} onClose={() => setOpen(false)} />}
    </section>
  );
}

/** What a scenarios job's page adds: the exploration it came from, its tests and the pull request. */
export function ScenarioFacts({ jobId, projectId, projectKey, canEdit = false }: { jobId: number; projectId: number; projectKey: string; canEdit?: boolean }) {
  const scenarios = useRemote(
    () => api.get<E2eScenarioJob>(`${BASE}/jobs/${jobId}/scenarios`),
    [jobId],
    (event) => event.projectId === projectId && event.kind === 'e2e.job' && event.payload.jobId === jobId,
  );

  if (!scenarios.data) {
    return scenarios.error ? <ErrorNote message={scenarios.error} /> : null;
  }

  const sourceRunId = scenarios.data.job.sourceRunId;

  return (
    <section className="panel" aria-label={t('Scenarios')}>
      <header className="panel-head">
        <h2>{t('Scenarios')}</h2>
        {sourceRunId !== null && <Link href={runPath(projectKey, sourceRunId)}>{t('Open the exploration')}</Link>}
      </header>
      <ol className="e2e-scenario-jobs">
        <ScenarioJobCard scenarios={scenarios.data} projectKey={projectKey} onJobPage canEdit={canEdit} />
      </ol>
    </section>
  );
}
