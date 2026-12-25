// The report of an exploration (TEAM-28) on its run's page, and the list of a project's past
// explorations on the Tests page. What the report says comes from the record the run keeps
// (`E2eRunDetail.explore`, read by `reportOf`); its recording and the findings' screenshots from the
// session of the exploration's one result (`GET /results/{id}`). Its steps and findings can become e2e
// tests (TEAM-30, `scenarios.tsx`).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { api } from '@/api.ts';
import type { E2eExploration } from '@/bindings/E2eExploration.ts';
import type { E2eExplorationTrend } from '@/bindings/E2eExplorationTrend.ts';
import type { E2eExplorations } from '@/bindings/E2eExplorations.ts';
import type { E2eFindingIssue } from '@/bindings/E2eFindingIssue.ts';
import type { E2eProjectTests } from '@/bindings/E2eProjectTests.ts';
import type { E2eRun } from '@/bindings/E2eRun.ts';
import type { E2eRunResult } from '@/bindings/E2eRunResult.ts';
import type { E2eSession } from '@/bindings/E2eSession.ts';
import type { E2eSessionStep } from '@/bindings/E2eSessionStep.ts';
import type { Project } from '@/bindings/Project.ts';
import { IssueKey } from '@/components/issue-bits.tsx';
import { Button, Empty, ErrorNote, SkeletonRows, Tag, useBusy } from '@/components/ui.tsx';
import { countOf, formatDateTime, t } from '@/i18n/index.ts';
import { Link } from '@/router.tsx';
import { useRemote, type Remote } from '@/session.tsx';

import { issueLinks, type Acting, type FindingBug } from './actions.tsx';
import {
  ENDED_TEXT,
  KIND_TEXT,
  SEVERITY_TEXT,
  STEP_STATUS_TEXT,
  evidenceOf,
  findingsToFile,
  foundText,
  issueOf,
  orderFindings,
  sessionStepOf,
  stepsRun,
  toggled,
  trendOf,
  unfiled,
  type Evidence,
  type ExplorationReport,
  type ExploreFinding,
  type ExploreStep,
  type TrendPoint,
} from './exploration.ts';
import { librarySources, stepsToSave } from './library.ts';
import { SaveToLibraryDialog } from './library.tsx';
import { Player, offsetIn, recordingFor, recordingsOf, stepAt, type Recording } from './player.tsx';
import { localRecording, partsToWatch } from './recordings.ts';
import { ScenariosPanel } from './scenarios.tsx';
import { BASE, RunStatusTag, Stat, artifactUrl, duration, isOurs, runPath } from './shared.tsx';

const STEP_TONE: Record<string, 'green' | 'red' | 'amber' | 'neutral'> = { passed: 'green', failed: 'red', blocked: 'amber', exhausted: 'amber' };

/** A cost as the runs show one: four places under ten cents. */
function cost(usd: number): string {
  return `$${usd.toFixed(usd < 0.1 ? 4 : 2)}`;
}

/** How many issues and warnings, or that nothing was found. */
function FoundTags({ issues, warnings }: { issues: number; warnings: number }) {
  return (
    <>
      {issues > 0 && <Tag tone="red">{countOf(issues, 'issue', 'issues', 'issue (finding)')}</Tag>}
      {warnings > 0 && <Tag tone="amber">{countOf(warnings, 'warning', 'warnings')}</Tag>}
      {issues + warnings === 0 && <Tag tone="green">{t('nothing found')}</Tag>}
    </>
  );
}

function endedText(ended: string | null): string | null {
  return ended === null ? null : ENDED_TEXT[ended] ? t(ENDED_TEXT[ended]) : ended;
}

function stepAnchor(index: number): string {
  return `e2e-explore-step-${index}`;
}

export function StepRow({
  step,
  current,
  onSeek,
  chosen = false,
  onChoose = null,
}: {
  step: ExploreStep;
  current: boolean;
  onSeek: (() => void) | null;
  chosen?: boolean;
  /** Ticks it for "Save steps to the library" (those who may edit, a step that can be saved). */
  onChoose?: (() => void) | null;
}) {
  const label = step.title || t('Step {index}', { index: step.index });
  const head = (
    <>
      <span className="e2e-explore-step-number">{step.index}</span>
      <strong className="e2e-explore-step-title">{step.title || t('Step {index}', { index: step.index })}</strong>
      {step.status && <Tag tone={STEP_TONE[step.status]}>{t(STEP_STATUS_TEXT[step.status])}</Tag>}
      {step.durationMs !== null && <span className="muted">{duration(step.durationMs)}</span>}
    </>
  );

  return (
    <li id={stepAnchor(step.index)} className={current ? 'e2e-explore-step e2e-explore-step-now' : 'e2e-explore-step'} aria-current={current ? 'step' : undefined}>
      <div className="e2e-explore-step-line">
        {onChoose && <input type="checkbox" checked={chosen} aria-label={t('Choose “{title}” for the library', { title: label })} onChange={onChoose} />}
        {onSeek ? (
          <button type="button" className="e2e-explore-step-head" title={t('Show this step in the recording')} onClick={onSeek}>
            {head}
          </button>
        ) : (
          <div className="e2e-explore-step-head">{head}</div>
        )}
      </div>
      {step.instruction && <p className="muted">{step.instruction}</p>}
      {step.summary && <p>{step.summary}</p>}
      {step.errorCode && <code className="e2e-explore-code">{step.errorCode}</code>}
    </li>
  );
}

function Screenshot({ evidence, title }: { evidence: Evidence; title: string }) {
  if (evidence.state === 'shown') {
    return (
      <a className="e2e-explore-shot" href={evidence.url} target="_blank" rel="noreferrer" title={t('Open the screenshot')}>
        <img src={evidence.url} alt={title} loading="lazy" />
      </a>
    );
  }

  if (evidence.state === 'removed') {
    return <p className="muted">{t('The screenshot was removed.')}</p>;
  }

  if (evidence.state === 'not-sent') {
    return <p className="muted">{t('The runner has not sent the screenshot.')}</p>;
  }

  return null;
}

/** The issue a finding was filed as: its key, which opens it, and its status. */
export function FiledIssue({ issue }: { issue: E2eFindingIssue }) {
  // The words of the toast that filed it, with the key as a link in place of `{key}`.
  const [before, after = ''] = t('Created {key}').split('{key}');

  return (
    <span className="e2e-finding-filed" title={issue.summary}>
      {before}
      <IssueKey issue={issue} done={issue.category === 'done'} />
      {after}
      <Tag tone={issue.category === 'done' ? 'green' : issue.category === 'in_progress' ? 'blue' : 'neutral'}>{issue.status}</Tag>
    </span>
  );
}

export function FindingCard({
  finding,
  evidence,
  step,
  onStep,
  onBug,
  bugLabel,
  issue,
  chosen,
  onChoose,
}: {
  finding: ExploreFinding;
  evidence: Evidence;
  step: ExploreStep | null;
  onStep: (() => void) | null;
  onBug: (() => void) | null;
  bugLabel: string;
  /** The issue it was filed as: shown in place of the button, to anyone who sees the run. */
  issue: E2eFindingIssue | null;
  chosen: boolean;
  /** Ticks it for "Create issues" (those who may edit, while it has no issue). */
  onChoose: (() => void) | null;
}) {
  const title = finding.title || t('Finding of an exploration');

  return (
    <li className={`e2e-finding e2e-finding-${finding.kind}`}>
      <header className="e2e-finding-head">
        {!issue && onChoose && <input type="checkbox" checked={chosen} aria-label={t('Choose “{title}”', { title })} onChange={onChoose} />}
        <Tag tone={finding.kind === 'issue' ? 'red' : 'amber'}>{t(KIND_TEXT[finding.kind])}</Tag>
        {finding.severity !== null && <Tag>{t(SEVERITY_TEXT[finding.severity])}</Tag>}
        <strong>{title}</strong>
        {issue ? (
          <FiledIssue issue={issue} />
        ) : (
          onBug && (
            <Button size="sm" icon="plus" onClick={onBug}>
              {bugLabel}
            </Button>
          )
        )}
      </header>
      <dl className="e2e-finding-facts">
        <dt>{t('Expected')}</dt>
        <dd>{finding.expected}</dd>
        <dt>{t('Actual')}</dt>
        <dd>{finding.actual}</dd>
        {finding.path && (
          <>
            <dt>{t('Page')}</dt>
            <dd>
              <code className="e2e-explore-code">{finding.path}</code>
            </dd>
          </>
        )}
        {finding.step !== null && (
          <>
            <dt>{t('Step')}</dt>
            <dd>
              {onStep ? (
                <button type="button" className="e2e-link-button" onClick={onStep}>
                  {step?.title ? `${finding.step}. ${step.title}` : t('Step {index}', { index: finding.step })}
                </button>
              ) : (
                <span>{step?.title ? `${finding.step}. ${step.title}` : t('Step {index}', { index: finding.step })}</span>
              )}
            </dd>
          </>
        )}
      </dl>
      {finding.reproduction.length > 0 && (
        <>
          <p className="e2e-finding-label">{t('Steps to reproduce')}</p>
          <ol className="e2e-finding-repro">
            {finding.reproduction.map((action, index) => (
              <li key={index}>{action}</li>
            ))}
          </ol>
        </>
      )}
      <Screenshot evidence={evidence} title={title} />
    </li>
  );
}

/** Why none of the exploration's recordings can be watched; null when one can, or there is none. */
export function recordingNote(recordings: Recording[]): string | null {
  if (recordings.length === 0 || recordings.some((recording) => recording.url !== null)) {
    return null;
  }

  const local = recordings.map((recording) => localRecording(recording.artifact)).find((path) => path !== null);

  if (local) {
    return t('On the runner computer, open {path} in the TeamHub data folder.', { path: local });
  }

  return recordings.some((recording) => recording.artifact.removed) ? t('The recording was removed: recordings of test runs are kept for 30 days') : t('The runner has not sent the recording.');
}

/** What the run did not keep of a record over 2 MB, leaving out what it lost none of. */
function trimmedText({ steps, findings }: { steps: number; findings: number }): string | null {
  if (steps > 0 && findings > 0) {
    return t('The report was over 2 MB, so the run did not keep {steps} and {findings} of the least severe findings.', { steps: countOf(steps, 'step', 'steps'), findings });
  }

  if (steps > 0) {
    return t('The report was over 2 MB, so the run did not keep {steps}.', { steps: countOf(steps, 'step', 'steps') });
  }

  return findings > 0 ? t('The report was over 2 MB, so the run did not keep {findings} of the least severe findings.', { findings }) : null;
}

/**
 * “Wiedza z poprzednich przebiegów” (TEAM-29): what the agent was handed of earlier runs of the
 * project, as its instructions, folded until opened. Nothing when it was handed none.
 */
export function BriefNote({ brief }: { brief: string | null }) {
  if (brief === null || brief.trim() === '') {
    return null;
  }

  return (
    <details className="e2e-brief">
      <summary>{t('Knowledge from earlier runs')}</summary>
      <p className="muted">{t('The agent was handed this as its instructions, beside the goal: the titles of the project’s library steps and the findings earlier explorations reported.')}</p>
      <pre className="e2e-brief-text">{brief}</pre>
    </details>
  );
}

/**
 * The report of an exploration: its goal, why it ended and the agent's summary with the budgets and
 * the cost; the steps the agent ran, each of which seeks the recording to its moment; and the
 * findings, issues before warnings and the most severe first, each with its evidence.
 */
export function ExplorationReportView({
  report,
  run,
  results,
  findingIssues = [],
  brief = null,
  project,
  data,
  act,
}: {
  report: ExplorationReport;
  run: E2eRun;
  results: E2eRunResult[];
  /** The issues findings were filed as (`E2eRunDetail.findingIssues`). */
  findingIssues?: E2eFindingIssue[];
  /** What earlier runs left, as the agent was handed it (`E2eRunDetail.brief`, TEAM-29). */
  brief?: string | null;
  project: Project;
  data: E2eProjectTests | undefined;
  act: (acting: Acting) => void;
}) {
  const result = results.find((candidate) => candidate.exploration) ?? null;
  const resultId = result?.id ?? null;
  const session = useRemote<E2eSession | null>(
    () => (resultId === null ? Promise.resolve(null) : api.get<E2eSession>(`${BASE}/results/${resultId}`)),
    [resultId],
    // A file that arrives (the recording, a screenshot) shows up.
    (event) => event.projectId === project.id && event.kind === 'e2e.artifact' && event.payload.runId === run.id,
  );
  const attempts = useMemo(() => session.data?.attempts ?? [], [session.data]);
  const recordings = useMemo(() => partsToWatch(attempts, recordingsOf), [attempts]);
  const artifacts = useMemo(() => attempts.flatMap((attempt) => attempt.artifacts), [attempts]);
  const playerSteps = useMemo(() => report.steps.map(sessionStepOf), [report.steps]);
  const findings = useMemo(() => orderFindings(report.findings), [report.findings]);
  const [chosen, setChosen] = useState<ReadonlySet<string>>(() => new Set());
  // The steps ticked for the library: a selection of its own, apart from the findings' and the scenarios'.
  const [forLibrary, setForLibrary] = useState<ReadonlySet<string>>(() => new Set());
  // The steps the save dialog was opened with: they stay as they were while it is open.
  const [saving, setSaving] = useState<ExploreStep[] | null>(null);
  const videoRef = useRef<HTMLVideoElement>(null);
  const playable = recordings.findIndex((recording) => recording.url !== null);
  const [recordingIndex, setRecordingIndex] = useState(Math.max(0, playable));
  const [seconds, setSeconds] = useState(0);
  const recording = playable === -1 ? null : (recordings[recordingIndex] ?? null);
  const current: E2eSessionStep | null = recording && recording.url !== null ? stepAt(playerSteps, recording, seconds) : null;
  const issues = report.findings.filter((finding) => finding.kind === 'issue').length;
  const noRecording = recordingNote(recordings);
  const lost = report.trimmed ? trimmedText(report.trimmed) : null;
  // What the exploration took: the run's, unless the run also ran the suite; then its result's own.
  const spent = run.explored || !result ? { durationMs: run.durationMs, costUsd: run.costUsd } : { durationMs: result.durationMs, costUsd: result.costUsd };

  /** The playhead moved. It is only taken up when another step is showing: this is told on every frame. */
  const follow = useCallback(
    (at: number) => {
      if (recording) {
        setSeconds((earlier) => (stepAt(playerSteps, recording, earlier)?.index === stepAt(playerSteps, recording, at)?.index ? earlier : at));
      }
    },
    [playerSteps, recording],
  );

  // The recordings arrive after the report: the first that can play is shown once they do.
  useEffect(() => {
    setRecordingIndex(Math.max(0, playable));
  }, [playable]);

  /** Shows a step in the recording: the one it is best watched in, at its moment. */
  const seek = useCallback(
    (step: E2eSessionStep) => {
      const wanted = recordingFor(step, recordings, recordingIndex);
      const offset = recordings[wanted] ? offsetIn(step, recordings[wanted]) : null;

      if (offset === null) {
        return;
      }

      setRecordingIndex(wanted);
      setSeconds(offset);
      // Another recording loads first; the seek waits for its metadata.
      requestAnimationFrame(() => {
        const video = videoRef.current;

        if (!video) {
          return;
        }

        video.scrollIntoView({ block: 'nearest', behavior: 'smooth' });

        const go = () => {
          video.currentTime = offset;
        };

        if (video.readyState >= 1) {
          go();
        } else {
          video.addEventListener('loadedmetadata', go, { once: true });
        }
      });
    },
    [recordings, recordingIndex],
  );

  /** A step can be found in the recording when one can play and the step says when it started. */
  const seekerOf = (step: ExploreStep): (() => void) | null => {
    const shaped = sessionStepOf(step);

    return playable !== -1 && recordings.some((candidate) => offsetIn(shaped, candidate) !== null) ? () => seek(shaped) : null;
  };

  const stepOf = (finding: ExploreFinding): ExploreStep | null => (finding.step === null ? null : (report.steps.find((candidate) => candidate.index === finding.step) ?? null));
  /** What filing a finding needs: its step's title and its screenshot, when it has them, and where its links lead. */
  const bugOf = (finding: ExploreFinding): FindingBug => {
    const evidence = evidenceOf(finding, artifacts, artifactUrl);

    return {
      finding,
      runId: run.id,
      stepTitle: stepOf(finding)?.title || null,
      screenshotUrl: evidence.state === 'shown' ? evidence.url : null,
      // Filing needs the project's data (`canEdit`), so it is there: its links are whole.
      links: issueLinks(data),
    };
  };
  const open = unfiled(findings, findingIssues);
  const toFile = findingsToFile(findings, findingIssues, chosen);
  // Steps of an exploration go to the library, as tests are made from them, from explorations alone.
  const saveable = data?.canEdit && run.explored ? librarySources(report) : [];
  const libraryChoice = new Set([...forLibrary].map(Number));
  const toSave = stepsToSave(report, libraryChoice);

  const goToStep = (index: number): (() => void) | null => {
    const step = report.steps.find((candidate) => candidate.index === index);

    if (!step) {
      return null;
    }

    const seeker = seekerOf(step);

    return () => {
      document.getElementById(stepAnchor(index))?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
      seeker?.();
    };
  };

  return (
    <>
      <section className="panel e2e-exploration" aria-label={t('Exploration')}>
        <header className="panel-head">
          <h2>{t('Exploration')}</h2>
          <FoundTags issues={issues} warnings={report.findings.length - issues} />
        </header>
        <div className="e2e-exploration-body">
          <p className="e2e-job-goal">{report.goal}</p>
          {report.ended && <p className="muted">{endedText(report.ended)}</p>}
          {report.summary && <p>{report.summary}</p>}
          <div className="e2e-stats">
            <Stat label={t('steps')} value={report.maxSteps !== null ? `${stepsRun(report)} / ${report.maxSteps}` : stepsRun(report)} />
            <Stat label={t('time')} value={report.timeoutMs !== null ? `${duration(spent.durationMs)} / ${duration(report.timeoutMs)}` : duration(spent.durationMs)} />
            {spent.costUsd !== null && <Stat label={t('model cost')} value={cost(spent.costUsd)} />}
          </div>
          {lost && <p className="muted">{lost}</p>}
          <BriefNote brief={brief} />
        </div>
      </section>

      <section className="panel" aria-label={t('Steps of the exploration')}>
        <header className="panel-head">
          <h2>{t('Steps of the exploration')}</h2>
          <span className="tab-count">{stepsRun(report)}</span>
          {saveable.length > 0 && (
            <Button size="sm" icon="book" className="e2e-library-save" onClick={() => setSaving(toSave)}>
              {t('Save steps to the library ({count})', { count: toSave.length })}
            </Button>
          )}
        </header>
        {session.error && <ErrorNote message={session.error} />}
        {recording && recording.url !== null && (
          <div className="e2e-explore-player">
            <Player recordings={recordings} index={recordingIndex} onIndex={setRecordingIndex} videoRef={videoRef} steps={playerSteps} current={current} onTime={follow} onStep={seek} />
          </div>
        )}
        {noRecording && <p className="muted panel-empty">{noRecording}</p>}
        {report.steps.length === 0 ? (
          <p className="muted panel-empty">{report.trimmed && report.trimmed.steps > 0 ? t('The steps were not kept: the report was over 2 MB.') : t('The agent ran no steps.')}</p>
        ) : (
          <ol className="e2e-explore-steps">
            {report.steps.map((step) => (
              <StepRow
                key={step.index}
                step={step}
                current={current?.index === step.index}
                onSeek={seekerOf(step)}
                chosen={libraryChoice.has(step.index)}
                onChoose={saveable.includes(step) ? () => setForLibrary((earlier) => toggled(earlier, String(step.index))) : null}
              />
            ))}
          </ol>
        )}
      </section>

      <section className="panel" aria-label={t('Findings')}>
        <header className="panel-head">
          <h2>{t('Findings')}</h2>
          <span className="tab-count">{findings.length}</span>
          {data?.canEdit && toFile.length > 0 && (
            <Button size="sm" icon="plus" className="e2e-findings-file-all" onClick={() => act({ kind: 'findings', bugs: toFile.map(bugOf) })}>
              {toFile.length < open.length ? t('Create issues for the chosen ({count})', { count: toFile.length }) : t('Create issues for all ({count})', { count: toFile.length })}
            </Button>
          )}
        </header>
        {findings.length === 0 ? (
          <p className="muted panel-empty">{report.trimmed && report.trimmed.findings > 0 ? t('The findings were not kept: the report was over 2 MB.') : t('The agent found nothing to report.')}</p>
        ) : (
          <ol className="e2e-findings">
            {findings.map((finding) => (
              <FindingCard
                key={finding.key}
                finding={finding}
                evidence={evidenceOf(finding, artifacts, artifactUrl)}
                step={stepOf(finding)}
                onStep={finding.step === null ? null : goToStep(finding.step)}
                bugLabel={data?.bugTypeId ? t('Create bug') : t('Create issue')}
                onBug={data?.canEdit ? () => act({ kind: 'finding', bug: bugOf(finding) }) : null}
                issue={issueOf(finding, findingIssues)}
                chosen={chosen.has(finding.key)}
                onChoose={data?.canEdit ? () => setChosen((earlier) => toggled(earlier, finding.key)) : null}
              />
            ))}
          </ol>
        )}
      </section>

      {saving && <SaveToLibraryDialog run={run} projectKey={project.key} steps={saving} onClose={() => setSaving(null)} />}

      {/* A run of the suite can carry an exploration's record too: tests are made from explorations alone. */}
      {run.explored && <ScenariosPanel run={run} report={report} project={project} canEdit={data?.canEdit ?? false} />}
    </>
  );
}

/** One past exploration in the list: it opens the report on its run's page. */
export function ExplorationRow({ item, projectKey }: { item: E2eExploration; projectKey: string }) {
  const ended = endedText(item.ended);
  const found = foundText(item);

  return (
    <Link href={runPath(projectKey, item.id)} className="e2e-run e2e-explore-row">
      <span className="e2e-run-name">
        <RunStatusTag status={item.status} />
        <strong className="e2e-explore-goal">{item.goal || t('Run {id}', { id: item.id })}</strong>
      </span>
      <span className="e2e-explore-found">
        <FoundTags issues={item.issues} warnings={item.warnings} />
        {item.findingsNotKept > 0 && <Tag title={t('The report was over 2 MB')}>{t('{count} not kept', { count: item.findingsNotKept })}</Tag>}
        {found && <span title={t('Repeated: an earlier exploration of the project reported it already (same title and path).')}>{t(found[0], found[1])}</span>}
      </span>
      <span className="muted e2e-explore-line">
        {[formatDateTime(item.startedAt), ended, countOf(item.steps, 'step', 'steps'), item.durationMs !== null ? duration(item.durationMs) : null, item.costUsd !== null ? cost(item.costUsd) : null]
          .filter(Boolean)
          .join(' · ')}
      </span>
    </Link>
  );
}

/** A number of the trend with its bar: `share` of the largest in the trend. */
function TrendBar({ text, share }: { text: string; share: number }) {
  return (
    <span className="e2e-trend-cell">
      <span className="e2e-trend-value">{text}</span>
      <span className="e2e-trend-bar" aria-hidden="true">
        <span style={{ width: `${Math.round(share * 100)}%` }} />
      </span>
    </span>
  );
}

/** New and repeated findings as one bar: new ones first. */
function FoundBar({ point }: { point: TrendPoint }) {
  const label = t('{new} new, {repeated} repeated', { new: point.newFindings, repeated: point.repeatedFindings });

  return (
    <span className="e2e-trend-cell" title={label}>
      <span className="e2e-trend-value">
        {point.newFindings} / {point.repeatedFindings}
      </span>
      {/* No findings: the neutral track, as amber is what was found before. */}
      <span className={point.newShare === null ? 'e2e-trend-bar' : 'e2e-trend-bar e2e-trend-found'} aria-hidden="true">
        {point.newShare !== null && <span style={{ width: `${Math.round(point.newShare * 100)}%` }} />}
      </span>
    </span>
  );
}

/**
 * How the project's newest explorations went, oldest first (TEAM-29): steps, time, cost, and new
 * against repeated findings, each with a bar against the largest in the table.
 */
export function ExplorationTrendTable({ explorations, projectKey }: { explorations: E2eExploration[]; projectKey: string }) {
  if (explorations.length < 2) {
    return null;
  }

  const points = trendOf(explorations);

  return (
    <section className="panel e2e-trend" aria-label={t('How explorations change')}>
      <header className="e2e-trend-head">
        <strong>{t('How explorations change')}</strong>
        <span className="muted">{t('The last {count} explorations, oldest first', { count: points.length })}</span>
      </header>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>{t('Started')}</th>
              <th>{t('Steps')}</th>
              <th>{t('Time')}</th>
              <th>{t('Cost')}</th>
              <th title={t('Repeated: an earlier exploration of the project reported it already (same title and path).')}>{t('New / repeated findings')}</th>
            </tr>
          </thead>
          <tbody>
            {points.map((point) => (
              <tr key={point.id}>
                <td className="cell-date">
                  <Link href={runPath(projectKey, point.id)}>{formatDateTime(point.startedAt)}</Link>
                </td>
                <td>
                  <TrendBar text={String(point.steps)} share={point.stepsShare} />
                </td>
                <td>
                  <TrendBar text={point.durationMs === null ? '–' : duration(point.durationMs)} share={point.durationShare} />
                </td>
                <td>
                  <TrendBar text={point.costUsd === null ? '–' : cost(point.costUsd)} share={point.costShare} />
                </td>
                <td>
                  <FoundBar point={point} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

/**
 * The trend of the project's explorations, loaded on its own (the list below may be paged) and
 * shown above a list of `listed` of them: while it loads, a placeholder holds its place, and an
 * error says it could not be loaded. A list of fewer than two has no trend, so nothing either.
 */
export function ExplorationTrend({ trend, listed, projectKey }: { trend: Pick<Remote<E2eExplorationTrend>, 'data' | 'error'>; listed: number; projectKey: string }) {
  if (trend.data) {
    return <ExplorationTrendTable explorations={trend.data.explorations} projectKey={projectKey} />;
  }

  if (listed < 2) {
    return null;
  }

  return trend.error ? (
    <ErrorNote message={trend.error} />
  ) : (
    <section className="panel e2e-trend">
      <SkeletonRows rows={2} />
    </section>
  );
}

/**
 * Which explorations a first page of the list holds. The page is loaded again on any change to the
 * project's runs or their issues, most of which leave it as it was: only other explorations in it
 * start the list again.
 */
export function firstPageKey(page: E2eExplorations | undefined): string {
  return page ? page.explorations.map((item) => item.id).join(',') : '';
}

/** The older pages of the list, and the first page (`firstPageKey`) they follow; `more`: null until one is loaded. */
export type OlderPages = { key: string; items: E2eExploration[]; more: boolean | null };

/**
 * The older pages that follow the first page `key`: none when they were loaded after another first
 * page (a run arrived or went), so a render never joins a new first page to the old older rows.
 */
export function olderPages(older: OlderPages, key: string): OlderPages {
  return older.key === key ? older : { key, items: [], more: null };
}

/** A project's past explorations, newest first, each opening its report; older ones a page at a time. */
export function ExplorationList({ project }: { project: Project }) {
  const first = useRemote(() => api.get<E2eExplorations>(`${BASE}/projects/${encodeURIComponent(project.key)}/explorations`), [project.key], isOurs(project));
  // Asked for with the list, not after it.
  const trend = useRemote(() => api.get<E2eExplorationTrend>(`${BASE}/projects/${encodeURIComponent(project.key)}/explorations/trend`), [project.key], isOurs(project));
  const [loaded, setLoaded] = useState<OlderPages>({ key: '', items: [], more: null });
  const [busy, run] = useBusy();
  const key = firstPageKey(first.data);
  const older = olderPages(loaded, key);
  // The first page shown, so an older page asked for after another first page is dropped.
  const shown = useRef(key);

  useEffect(() => {
    shown.current = key;
  }, [key]);

  if (!first.data) {
    return first.error ? <ErrorNote message={first.error} /> : <SkeletonRows rows={4} />;
  }

  const items = [...first.data.explorations, ...older.items];
  const more = older.more ?? first.data.more;

  if (items.length === 0) {
    return <Empty icon="search" title={t('No exploration yet')}>{t('Start one with “Explore the app”: its report is listed here.')}</Empty>;
  }

  return (
    <>
      <ExplorationTrend trend={trend} listed={items.length} projectKey={project.key} />
      <section className="panel" aria-label={t('Explorations')}>
        <div className="e2e-runs">
          {items.map((item) => (
            <ExplorationRow key={item.id} item={item} projectKey={project.key} />
          ))}
        </div>
        {more && (
          <div className="e2e-explore-more">
            <Button
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  const last = items[items.length - 1];
                  const base = key;
                  const page = await api.get<E2eExplorations>(`${BASE}/projects/${encodeURIComponent(project.key)}/explorations?before=${last.id}`);

                  if (shown.current !== base) {
                    return;
                  }

                  setLoaded((earlier) => {
                    const kept = olderPages(earlier, base);

                    return { key: base, items: [...kept.items, ...page.explorations], more: page.more };
                  });
                })
              }
            >
              {t('Show older explorations')}
            </Button>
          </div>
        )}
      </section>
    </>
  );
}
