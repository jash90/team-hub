// What a run's page says of an exploration (`e2e explore`): the report's `run.explore` as the run
// keeps it (`E2eRunDetail.explore`, `docs/e2e-jobs.md` → "Exploring the app"), read defensively,
// since it is the framework's record as it came (`schema/report-v1.schema.json` of the `e2e`
// package: `explore`, `exploreStep`, `exploreFinding`). Pure, so `node --test` checks it
// (`modules/e2e/tests/web/explore.test.ts`); the report is drawn by `exploration-report.tsx`.

import type { E2eExploration } from '@/bindings/E2eExploration.ts';
import type { E2eFindingIssue } from '@/bindings/E2eFindingIssue.ts';
import type { E2eSessionArtifact } from '@/bindings/E2eSessionArtifact.ts';
import type { E2eSessionStep } from '@/bindings/E2eSessionStep.ts';

export type Exploration = {
  goal: string;
  /** Why it stopped: `finished`, `skipped`, `step-limit`, `time`, `stuck` or `aborted`. */
  ended: string | null;
  summary: string | null;
  steps: number;
  /** Findings of kind `issue` (functional defects) and `warning` (cosmetic). */
  issues: number;
  warnings: number;
};

/** Why an exploration stopped, as a sentence (`schema/report-v1.schema.json`, `explore.ended`). */
export const ENDED_TEXT: Record<string, string> = {
  finished: 'The agent covered the goal.',
  skipped: 'The agent found nothing a user could see to explore.',
  'step-limit': 'The agent used all its steps.',
  time: 'The time for the exploration ran out.',
  stuck: 'The agent got stuck.',
  aborted: 'The exploration was stopped.',
};

const text = (value: unknown): string | null => (typeof value === 'string' && value.trim() !== '' ? value : null);
const list = (value: unknown): unknown[] => (Array.isArray(value) ? value : []);

/** The record of an exploration, or null for a run that explored nothing. */
export function explorationOf(record: Record<string, unknown> | null | undefined): Exploration | null {
  if (!record || typeof record !== 'object') {
    return null;
  }

  const findings = list(record.findings).filter((finding): finding is Record<string, unknown> => typeof finding === 'object' && finding !== null);

  return {
    goal: text(record.goal) ?? '',
    ended: text(record.ended),
    summary: text(record.summary),
    steps: list(record.steps).length,
    issues: findings.filter((finding) => finding.kind === 'issue').length,
    warnings: findings.filter((finding) => finding.kind === 'warning').length,
  };
}

/**
 * Whether "Create bug" is offered for a failed result: the issue it makes is linked to the result's
 * test, which the server refuses for the result of an exploration. Not in a run that explored only,
 * nor for the result under the virtual file `explore` of a run of the suite that also explored
 * (`E2eRunResult.exploration`, which an older server leaves out), nor in the run of a scenario
 * composed in team-hub (`E2eRun.scenarioRun`, TEAM-84), whose test is none of the suite's.
 */
export function canFileBug(result: { exploration?: boolean }, run: { explored: boolean; scenarioRun?: boolean }): boolean {
  return !run.explored && !run.scenarioRun && !result.exploration;
}

/** How a step of an exploration went (`exploreStep.status`). */
export type ExploreStepStatus = 'passed' | 'failed' | 'blocked' | 'exhausted';

/**
 * A step the agent planned and ran. The record names no address, action or screenshot for it,
 * and none is made up: where it is in the recording is told by when it started.
 */
export type ExploreStep = {
  index: number;
  title: string;
  instruction: string;
  status: ExploreStepStatus | null;
  summary: string | null;
  errorCode: string | null;
  startedAt: string | null;
  durationMs: number | null;
};

/** `issue`: a defect a user would hit; `warning`: cosmetic, blocks no task (the framework's own words). */
export type FindingKind = 'issue' | 'warning';

export type ExploreFinding = {
  /** What the finding is known by, as the server knows it (`findings::finding_key`): its `id`, else `#` and its index. */
  key: string;
  /** The order it was reported in. */
  index: number;
  kind: FindingKind;
  /** 1 (trivial) to 5 (critical); none when the record says something else. */
  severity: number | null;
  title: string;
  expected: string;
  actual: string;
  reproduction: string[];
  /** The page it was seen on. */
  path: string | null;
  /** The index of the step it was reported in. */
  step: number | null;
  /** The report's id of its screenshot, an artifact of the exploration's result (`ref` in its session). */
  artifactId: string | null;
};

export type ExplorationReport = {
  goal: string;
  ended: string | null;
  summary: string | null;
  maxSteps: number | null;
  timeoutMs: number | null;
  steps: ExploreStep[];
  findings: ExploreFinding[];
  /** What the run did not keep of a record over 2 MB (`trimmed`, set by the server); null when it kept it whole. */
  trimmed: { steps: number; findings: number } | null;
};

export const STEP_STATUS_TEXT: Record<ExploreStepStatus, string> = { passed: 'passed', failed: 'failed', blocked: 'blocked', exhausted: 'ended at its limit' };

/** A finding's severity in words (the framework's `SEVERITY_WORDS`). */
export const SEVERITY_TEXT: Record<number, string> = {
  5: 'critical severity',
  4: 'high severity',
  3: 'medium severity',
  2: 'low severity',
  1: 'trivial severity',
};

export const KIND_TEXT: Record<FindingKind, string> = { issue: 'defect', warning: 'cosmetic warning' };

const STEP_STATUSES: readonly string[] = ['passed', 'failed', 'blocked', 'exhausted'];

const record = (value: unknown): Record<string, unknown> | null => (typeof value === 'object' && value !== null && !Array.isArray(value) ? (value as Record<string, unknown>) : null);
const whole = (value: unknown, least: number): number | null => (typeof value === 'number' && Number.isInteger(value) && value >= least ? value : null);
const moment = (value: unknown): string | null => {
  const given = text(value);

  return given !== null && !Number.isNaN(Date.parse(given)) ? given : null;
};

function stepOf(value: unknown): ExploreStep | null {
  const step = record(value);
  const index = whole(step?.index, 1);

  if (!step || index === null) {
    return null;
  }

  return {
    index,
    title: text(step.title) ?? '',
    instruction: text(step.instruction) ?? '',
    status: typeof step.status === 'string' && STEP_STATUSES.includes(step.status) ? (step.status as ExploreStepStatus) : null,
    summary: text(step.summary),
    errorCode: text(step.errorCode),
    startedAt: moment(step.startedAt),
    durationMs: whole(step.durationMs, 0),
  };
}

function findingOf(value: unknown, position: number): ExploreFinding | null {
  const finding = record(value);

  // Without a kind it cannot be placed among issues or warnings.
  if (!finding || (finding.kind !== 'issue' && finding.kind !== 'warning')) {
    return null;
  }

  const severity = whole(finding.severity, 1);
  const index = whole(finding.index, 0) ?? position;
  const id = text(finding.id);

  return {
    key: id ?? `#${index}`,
    index,
    kind: finding.kind,
    severity: severity !== null && severity <= 5 ? severity : null,
    title: text(finding.title) ?? '',
    expected: text(finding.expected) ?? '',
    actual: text(finding.actual) ?? '',
    reproduction: list(finding.reproduction).filter((action): action is string => typeof action === 'string' && action.trim() !== ''),
    path: text(finding.path),
    step: whole(finding.step, 1),
    artifactId: text(finding.artifactId),
  };
}

/**
 * The report of an exploration, or null for a run that explored nothing. A step without an index
 * and a finding without a kind are left out; any other field that is missing or of another shape
 * is taken as not said.
 */
export function reportOf(explore: Record<string, unknown> | null | undefined): ExplorationReport | null {
  const given = record(explore);

  if (!given) {
    return null;
  }

  const budgets = record(given.budgets);
  const trimmed = record(given.trimmed);

  return {
    goal: text(given.goal) ?? '',
    ended: text(given.ended),
    summary: text(given.summary),
    maxSteps: whole(budgets?.maxSteps, 1),
    timeoutMs: whole(budgets?.timeoutMs, 1),
    steps: list(given.steps).flatMap((step) => stepOf(step) ?? []),
    findings: list(given.findings).flatMap((finding, position) => findingOf(finding, position) ?? []),
    trimmed: trimmed ? { steps: whole(trimmed.steps, 0) ?? 0, findings: whole(trimmed.findings, 0) ?? 0 } : null,
  };
}

/** How many steps the agent ran, also those the run did not keep. */
export function stepsRun(report: ExplorationReport): number {
  return report.steps.length + (report.trimmed?.steps ?? 0);
}

/** Issues before warnings, the most severe first, then in the order reported (as the framework's own reports list them). */
export function orderFindings(findings: ExploreFinding[]): ExploreFinding[] {
  return [...findings].sort((a, b) => Number(a.kind === 'warning') - Number(b.kind === 'warning') || (b.severity ?? 0) - (a.severity ?? 0) || a.index - b.index);
}

/**
 * A step in the shape the player marks and seeks by (`Player`, `offsetIn`): its index, its title
 * and when it started. A step that did not pass shows as one that did not finish, unless it failed.
 */
export function sessionStepOf(step: ExploreStep): E2eSessionStep {
  return {
    index: step.index,
    api: `#${step.index}`,
    label: step.title,
    status: step.status === 'passed' ? 'passed' : step.status === 'failed' ? 'failed' : 'cancelled',
    startedAt: step.startedAt,
    durationMs: step.durationMs ?? 0,
    file: null,
    line: null,
    phase: null,
    error: null,
    explanation: step.summary,
    events: [],
    moreEvents: 0,
    location: null,
    changes: [],
    moreChanges: 0,
    artifacts: [],
  };
}

/** What can be shown of a finding's screenshot. */
export type Evidence = { state: 'shown'; url: string } | { state: 'removed' } | { state: 'not-sent' } | { state: 'none' };

/**
 * A finding's screenshot among the artifacts of the exploration's result: its `artifactId` is the
 * report's id of one, which the session names `ref`; `urlOf` gives the address of an uploaded file.
 */
export function evidenceOf(finding: Pick<ExploreFinding, 'artifactId'>, artifacts: E2eSessionArtifact[], urlOf: (id: number) => string): Evidence {
  const artifact = finding.artifactId === null ? undefined : artifacts.find((candidate) => candidate.ref === finding.artifactId);

  if (!artifact) {
    return { state: 'none' };
  }

  if (artifact.artifactId !== null) {
    return { state: 'shown', url: urlOf(artifact.artifactId) };
  }

  return artifact.removed ? { state: 'removed' } : { state: 'not-sent' };
}

/**
 * Whether the Tests page has only explorations to show: no run of the suite has arrived (so there is
 * no latest run, and no tests), but an exploration has. The page shows the tabs of `NO_RUN_TABS`
 * under its empty state either way, the explorations first.
 */
export function explorationsOnly(page: { latestRun: unknown; runs: { explored: boolean }[] }): boolean {
  return page.latestRun === null && page.runs.some((run) => run.explored);
}

/**
 * The tabs of the Tests page of a project with no run of the suite yet: its explorations, the step
 * library and the scenarios composed of its steps (TEAM-84), there before anything has run. Their
 * labels are phrases to translate.
 */
export const NO_RUN_TABS: { id: string; label: string }[] = [
  { id: 'explorations', label: 'Explorations' },
  { id: 'library', label: 'Library' },
  { id: 'library-scenarios', label: 'Scenarios from steps' },
];

/** Which of those tabs a stored choice opens: the explorations, unless it is one of the others. */
export function noRunTab(stored: string): string {
  return stored === 'library' || stored === 'library-scenarios' ? stored : 'explorations';
}

/**
 * What a job's page says of an exploration's model, as a text to translate and its values
 * (`E2eJob.model`, `modelProvider`, `modelSource`): the requester's own Codex sign-in when it asked
 * for that (TEAM-134), or their own Claude subscription (TEAM-157); the organization's key once a runner was handed it. Until a runner takes the
 * job nothing is decided, since the key goes with the claim; after that, a job with no key went with
 * the suite's own model (or its runner said the suite's own ran instead, which also ends the sign-in's: a
 * `scenarios` job keeps its source for its next batch, and drops its model instead, TEAM-163).
 */
export function modelFact(job: { state: string; model: string | null; modelProvider: string | null; modelSource?: string | null }): [string, Record<string, string>] {
  if (job.modelSource === 'codex-login' && job.model) {
    return ['{model} (Codex sign-in)', { model: job.model }];
  }

  if (job.modelSource === 'claude-login' && job.model) {
    return ['{model} (Claude subscription)', { model: job.model }];
  }

  if (job.modelProvider) {
    return ['{model}, with the organization’s key', { model: job.model ?? '' }];
  }

  if (job.state === 'queued') {
    return job.model ? ['{model}, once a runner takes the job', { model: job.model }] : ['decided when a runner takes the job', {}];
  }

  return ['the suite’s own', {}];
}

/**
 * What a job's page says of an exploration's time limit (`E2eJob.timeoutMs`, TEAM-133), as a text to
 * translate and its values: in minutes, as the dialog asks for it, to a tenth of one when the job
 * was asked for in ms that make no whole minute, with the decimal mark of the interface's language.
 */
export function timeLimitFact(timeoutMs: number, language: 'en' | 'pl' = 'en'): [string, Record<string, string>] {
  const minutes = (Math.round(timeoutMs / 6_000) / 10).toLocaleString(language === 'pl' ? 'pl-PL' : 'en-GB', { maximumFractionDigits: 1 });

  return ['{minutes} min', { minutes }];
}

/** The issue a finding was filed as, when it was (`E2eRunDetail.findingIssues`). */
export function issueOf(finding: Pick<ExploreFinding, 'key'>, issues: E2eFindingIssue[]): E2eFindingIssue | null {
  return issues.find((issue) => issue.finding === finding.key) ?? null;
}

/** The findings no issue was filed as yet, in the order given. */
export function unfiled<T extends Pick<ExploreFinding, 'key'>>(findings: T[], issues: E2eFindingIssue[]): T[] {
  return findings.filter((finding) => issueOf(finding, issues) === null);
}

/**
 * The findings "Create issues" files at once: those chosen by their boxes, else all of them; never
 * one that has its issue already (a box stays ticked while its issue is made).
 */
export function findingsToFile<T extends Pick<ExploreFinding, 'key'>>(findings: T[], issues: E2eFindingIssue[], chosen: ReadonlySet<string>): T[] {
  const open = unfiled(findings, issues);
  const picked = open.filter((finding) => chosen.has(finding.key));

  return picked.length > 0 ? picked : open;
}

/** The choice of findings with one more, or one fewer. */
export function toggled(chosen: ReadonlySet<string>, key: string): Set<string> {
  const next = new Set(chosen);

  if (!next.delete(key)) {
    next.add(key);
  }

  return next;
}

/**
 * The type the findings are filed as, picked first: the project's Bug when it has one, else its
 * first type an issue of its own can have (not an epic or a subtask, which the server refuses).
 */
export function findingTypes<T extends { id: number; level: string }>(types: T[], bugTypeId: number | null): { types: T[]; chosen: number | null } {
  const standard = types.filter((type) => type.level === 'standard');

  return { types: standard, chosen: bugTypeId !== null && standard.some((type) => type.id === bugTypeId) ? bugTypeId : (standard[0]?.id ?? null) };
}

// ---------- how explorations improve from run to run (TEAM-29) ----------

/**
 * One exploration of the trend on the Tests page (`GET /projects/{key}/explorations/trend`, oldest
 * first): its numbers, and each as a share of the largest in the trend, for its bar.
 */
export type TrendPoint = {
  id: number;
  startedAt: string;
  steps: number;
  durationMs: number | null;
  costUsd: number | null;
  newFindings: number;
  repeatedFindings: number;
  /** Shares from 0 to 1 of the largest of the trend; 0 for a number not known. */
  stepsShare: number;
  durationShare: number;
  costShare: number;
  /** Of its findings, the share of new ones; null without findings. */
  newShare: number | null;
};

type TrendSource = Pick<E2eExploration, 'id' | 'startedAt' | 'steps' | 'durationMs' | 'costUsd' | 'newFindings' | 'repeatedFindings'>;

/** `value` as a share of `largest`, from 0 to 1. */
export function shareOf(value: number | null, largest: number): number {
  return value === null || largest <= 0 ? 0 : Math.min(1, Math.max(0, value / largest));
}

/** The trend's explorations with the share of each number of the largest one. */
export function trendOf(explorations: readonly TrendSource[]): TrendPoint[] {
  const largest = (pick: (item: TrendSource) => number | null) => Math.max(0, ...explorations.map((item) => pick(item) ?? 0));
  const steps = largest((item) => item.steps);
  const durations = largest((item) => item.durationMs);
  const costs = largest((item) => item.costUsd);

  return explorations.map((item) => {
    const found = item.newFindings + item.repeatedFindings;

    return {
      id: item.id,
      startedAt: item.startedAt,
      steps: item.steps,
      durationMs: item.durationMs,
      costUsd: item.costUsd,
      newFindings: item.newFindings,
      repeatedFindings: item.repeatedFindings,
      stepsShare: shareOf(item.steps, steps),
      durationShare: shareOf(item.durationMs, durations),
      costShare: shareOf(item.costUsd, costs),
      newShare: found === 0 ? null : item.newFindings / found,
    };
  });
}

/** How many of an exploration's findings are new and how many repeated, as a sentence and its values. */
export function foundText(item: Pick<E2eExploration, 'newFindings' | 'repeatedFindings'>): [string, Record<string, number>] | null {
  if (item.newFindings + item.repeatedFindings === 0) {
    return null;
  }

  return ['{new} new, {repeated} repeated', { new: item.newFindings, repeated: item.repeatedFindings }];
}
