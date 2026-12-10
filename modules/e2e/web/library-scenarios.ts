// Scenarios composed of the steps of a project's library (TEAM-84, `docs/e2e-jobs.md` → "Running a
// scenario"): the draft the composer edits, the request it saves, what it warns of before a run,
// the runners a run can be sent to, and how each step of a run went. Pure, so `node --test` checks
// it (`modules/e2e/tests/web/library-scenarios.test.ts`); the screens are `library-scenarios.tsx`.
// A scenario may expect a result (TEAM-89): a test file the file its run downloads is compared with.
import type { E2eJobState } from '@/bindings/E2eJobState.ts';
import type { E2eLibraryResultCheck } from '@/bindings/E2eLibraryResultCheck.ts';
import type { E2eLibraryRunStep } from '@/bindings/E2eLibraryRunStep.ts';
import type { E2eLibraryRunStepStatus } from '@/bindings/E2eLibraryRunStepStatus.ts';
import type { E2eLibraryScenario } from '@/bindings/E2eLibraryScenario.ts';
import type { E2eLibraryScenarioInput } from '@/bindings/E2eLibraryScenarioInput.ts';
import type { E2eLibraryScenarioRun } from '@/bindings/E2eLibraryScenarioRun.ts';
import type { E2eLibraryStep } from '@/bindings/E2eLibraryStep.ts';
import type { E2eTestFileChoice } from '@/bindings/E2eTestFileChoice.ts';
import type { Runner } from '@/bindings/Runner.ts';

import { secretNamesIn } from './library.ts';

/** What the title of the login step names its account by; a scenario shows the account there. */
export const ACCOUNT_PLACEHOLDER = '{konto}';
/** What the title of the upload step names its test file by (TEAM-89); a scenario shows the file's name there. */
export const FILE_PLACEHOLDER = '{plik}';

/**
 * A step of the scenario being composed: a step of the library, the account of a login step, and
 * the test file an upload step uploads (only an upload step has `testFileId`).
 */
export type DraftStep = { stepId: number; account: string | null; testFileId?: number | null };

/**
 * The scenario as the composer edits it: with its expected file (none: no expected result) and the
 * step that downloads the result, counted from 1 (none: the last step).
 */
export type Draft = { name: string; description: string; steps: DraftStep[]; expectedFileId?: number | null; downloadPosition?: number | null };

/** A scenario as it is saved, to start editing from. */
export function draftOf(scenario: Pick<E2eLibraryScenario, 'name' | 'description' | 'steps'> & Partial<Pick<E2eLibraryScenario, 'expectedFileId' | 'downloadPosition'>>): Draft {
  return {
    name: scenario.name,
    description: scenario.description,
    steps: scenario.steps.map((step) => (step.kind === 'upload' ? { stepId: step.stepId, account: step.account, testFileId: step.testFileId ?? null } : { stepId: step.stepId, account: step.account })),
    expectedFileId: scenario.expectedFileId ?? null,
    downloadPosition: scenario.downloadPosition ?? null,
  };
}

/**
 * What the composer saves (`PUT /library/scenarios/{id}`): every step, in order, a login step with its
 * account, an upload step with its test file; and the expected file with the step that downloads the
 * result, which counts only with one.
 */
export function inputOf(draft: Draft): E2eLibraryScenarioInput {
  const expected = draft.expectedFileId ?? null;
  const download = expected === null ? null : (draft.downloadPosition ?? null);

  return {
    name: draft.name.trim(),
    description: draft.description.trim(),
    steps: draft.steps.map((step) => ({
      stepId: step.stepId,
      ...(step.account === null ? {} : { account: step.account }),
      ...(step.testFileId === undefined || step.testFileId === null ? {} : { testFileId: step.testFileId }),
    })),
    ...(expected === null ? {} : { expectedFileId: expected }),
    ...(download === null ? {} : { downloadPosition: download }),
  };
}

/** The step that downloads the result once the step at `index` has moved one place `by`: it follows its step. */
export function downloadAfterMove(position: number | null | undefined, index: number, by: -1 | 1, count: number): number | null {
  const to = index + by;

  if (position === null || position === undefined || index < 0 || index >= count || to < 0 || to >= count) {
    return position ?? null;
  }

  if (position === index + 1) {
    return to + 1;
  }

  return position === to + 1 ? index + 1 : position;
}

/**
 * The step that downloads the result once the step at `index` is removed: a step before it moves it
 * up one; the step itself gone, the last step downloads it again, and `lost` says so.
 */
export function downloadAfterRemoval(position: number | null | undefined, index: number): { position: number | null; lost: boolean } {
  if (position === null || position === undefined || position < index + 1) {
    return { position: position ?? null, lost: false };
  }

  return position === index + 1 ? { position: null, lost: true } : { position: position - 1, lost: false };
}

/** Whether the draft says something the saved scenario does not. */
export function isChanged(draft: Draft, saved: Draft): boolean {
  return JSON.stringify(inputOf(draft)) !== JSON.stringify(inputOf(saved));
}

/**
 * A step of the library added at the end: a login step signs in as the first account, an upload step
 * uploads the first test file, until another is picked.
 */
export function added(steps: DraftStep[], step: Pick<E2eLibraryStep, 'id' | 'kind'>, accounts: readonly string[], files: readonly Pick<E2eTestFileChoice, 'id'>[] = []): DraftStep[] {
  if (step.kind === 'upload') {
    return [...steps, { stepId: step.id, account: null, testFileId: files[0]?.id ?? null }];
  }

  return [...steps, { stepId: step.id, account: step.kind === 'sign_in' ? (accounts[0] ?? null) : null }];
}

/** The step at `index` moved one place up (`-1`) or down (`1`); at an end it stays. */
export function moved(steps: DraftStep[], index: number, by: -1 | 1): DraftStep[] {
  const to = index + by;

  if (index < 0 || index >= steps.length || to < 0 || to >= steps.length) {
    return steps;
  }

  const next = [...steps];
  [next[index], next[to]] = [next[to], next[index]];

  return next;
}

export function removed(steps: DraftStep[], index: number): DraftStep[] {
  return steps.filter((_, at) => at !== index);
}

export function withAccount(steps: DraftStep[], index: number, account: string): DraftStep[] {
  return steps.map((step, at) => (at === index ? { ...step, account } : step));
}

export function withTestFile(steps: DraftStep[], index: number, testFileId: number): DraftStep[] {
  return steps.map((step, at) => (at === index ? { ...step, testFileId } : step));
}

/** A step's title in a scenario: the login step's names the account it signs in as, the upload step's the file it uploads. */
export function stepTitle(title: string, account: string | null, file: string | null = null): string {
  const named = account ? title.split(ACCOUNT_PLACEHOLDER).join(account) : title;

  return file ? named.split(FILE_PLACEHOLDER).join(file) : named;
}

/** The test file an upload step uploads, when the project still has it; null when none is picked or it is gone. */
export function knownTestFile(testFileId: number | null | undefined, files: readonly E2eTestFileChoice[]): E2eTestFileChoice | null {
  return files.find((file) => file.id === testFileId) ?? null;
}

/** Whether the scenario's upload steps hand its run test files: only a runner that downloads them takes it. */
export function usesTestFiles(steps: readonly Pick<E2eLibraryScenario['steps'][number], 'kind'>[]): boolean {
  return steps.some((step) => step.kind === 'upload');
}

/** The account a login step signs in as, when the project still has it; null when none is picked or it is gone. */
export function knownAccount(account: string | null, accounts: readonly string[]): string | null {
  return account !== null && accounts.includes(account) ? account : null;
}

/** Whether a live event changes the project's scenarios as the composer shows them: the library, a run, the test settings (accounts, secrets, the app's address), or a test file. */
export function libraryEvent(projectId: number): (event: { projectId: number | null; kind: string }) => boolean {
  return (event) => event.projectId === projectId && (event.kind === 'e2e.library' || event.kind === 'e2e.job' || event.kind === 'e2e.settings' || event.kind === 'e2e.test_file');
}

/** What keeps the draft from being saved, each with its step's number (from 1), in words with `{n}`. */
export function draftProblems(
  draft: Draft,
  library: readonly Pick<E2eLibraryStep, 'id' | 'kind'>[],
  accounts: readonly string[],
  files: readonly E2eTestFileChoice[] = [],
): [string, Record<string, string | number>][] {
  const problems: [string, Record<string, string | number>][] = [];

  if (draft.name.trim() === '') {
    problems.push(['A scenario needs a name', {}]);
  }

  draft.steps.forEach((step, index) => {
    const known = library.find((candidate) => candidate.id === step.stepId);
    const n = index + 1;

    if (!known) {
      problems.push(['Step {n} is no longer in the library', { n }]);
    } else if (known.kind === 'sign_in' && knownAccount(step.account, accounts) === null) {
      problems.push(['Step {n} signs in: pick the test account it signs in as', { n }]);
    } else if (known.kind === 'upload' && knownTestFile(step.testFileId, files) === null) {
      problems.push(['Step {n} uploads a file: pick the test file it uploads', { n }]);
    }
  });

  const expected = draft.expectedFileId ?? null;
  const download = draft.downloadPosition ?? null;

  if (expected !== null && knownTestFile(expected, files) === null) {
    problems.push(['The expected file is no longer among the project’s test files: pick another, or none', {}]);
  }

  if (expected !== null && download !== null && (download < 1 || download > draft.steps.length)) {
    problems.push(['Step {n} downloads the result, but the scenario has no step {n}: pick another', { n: download }]);
  }

  return problems;
}

/**
 * The secrets the scenario's own name and description name as `{{NAME}}` (TEAM-93): a secret is
 * typed in only from a step's instruction, so in them it stays as written, read by anyone who sees
 * the project. (The value of a secret there the server refuses.)
 */
export function secretsInScenarioText(draft: Pick<Draft, 'name' | 'description'>): string[] {
  return secretNamesIn(`${draft.name}\n${draft.description}`);
}

/** The secrets the steps name that the project does not have: a run with one is refused. */
export function missingSecrets(draft: Draft, library: readonly Pick<E2eLibraryStep, 'id' | 'title' | 'instruction'>[], known: readonly string[]): string[] {
  const named = draft.steps.flatMap((step) => {
    const found = library.find((candidate) => candidate.id === step.stepId);

    return found ? secretNamesIn(`${found.title}\n${found.instruction}`) : [];
  });

  return [...new Set(named)].filter((name) => !known.includes(name));
}

/**
 * Where a run of a scenario can go, of the runners that test the project: those that run
 * scenarios composed in team-hub (a desktop app or runner from TEAM-84 on), and for a scenario with
 * test files (`withFiles`) download them (from TEAM-89 on), and can be named (one's own, connected or
 * not, since the job waits; services that are there), and whether a connected runner that takes
 * jobs from the queue runs them. Any other is never handed such a job.
 */
export function scenarioRunners(runners: Runner[], userId: number, withFiles = false): { nameable: Runner[]; queueRuns: boolean } {
  const able = runners.filter((runner) =>
    runner.work.some((work) => work.module === 'e2e' && work.what.includes('scenario runs') && (!withFiles || work.what.includes('scenario files'))),
  );

  return {
    nameable: able.filter((runner) => runner.userId === userId || (!runner.interactive && runner.online)),
    queueRuns: able.some((runner) => runner.online && runner.work.some((work) => work.module === 'e2e' && !work.pinnedOnly)),
  };
}

/** How a step of a run went, in words: `waiting` while the run has not reported. */
export const STEP_STATUS_TEXT: Record<E2eLibraryRunStepStatus | 'waiting', string> = {
  passed: 'passed',
  failed: 'failed',
  blocked: 'blocked',
  'timed-out': 'timed out',
  cancelled: 'cancelled',
  'not-run': 'not run',
  waiting: 'waiting',
};

export const STEP_STATUS_TONE: Record<E2eLibraryRunStepStatus | 'waiting', 'neutral' | 'blue' | 'green' | 'amber' | 'red'> = {
  passed: 'green',
  failed: 'red',
  blocked: 'amber',
  'timed-out': 'red',
  cancelled: 'neutral',
  'not-run': 'neutral',
  waiting: 'blue',
};

export function stepStatus(step: Pick<E2eLibraryRunStep, 'status'>): E2eLibraryRunStepStatus | 'waiting' {
  return step.status ?? 'waiting';
}

/** A run as its history shows it, in words. */
export const RUN_STATE_TEXT: Record<E2eJobState, string> = {
  queued: 'Waiting for a runner',
  claimed: 'Taken by a runner',
  running: 'Running the scenario',
  succeeded: 'Job finished',
  failed: 'Job failed',
  cancelled: 'Job cancelled',
};

export const RUN_STATE_TONE: Record<E2eJobState, 'neutral' | 'blue' | 'green' | 'red'> = { queued: 'neutral', claimed: 'blue', running: 'blue', succeeded: 'green', failed: 'red', cancelled: 'neutral' };

/**
 * How a run of a scenario went, as a whole (TEAM-89): failed when its job failed or a step did not
 * pass, and with an expected result also when the downloaded file does not match it; `checking`
 * while the file is compared. None while the job has not ended, or when it was cancelled.
 */
export function scenarioVerdict(run: Pick<E2eLibraryScenarioRun, 'state' | 'steps' | 'resultCheck'>): 'passed' | 'failed' | 'checking' | null {
  if (run.state === 'cancelled' || !['succeeded', 'failed'].includes(run.state)) {
    return null;
  }

  if (run.state === 'failed' || run.steps.length === 0 || run.steps.some((step) => step.status !== 'passed')) {
    return 'failed';
  }

  const check = run.resultCheck ?? null;

  if (check === null) {
    return 'passed';
  }

  if (check.outcome === null) {
    return 'checking';
  }

  return check.outcome === 'matches' ? 'passed' : 'failed';
}

export const VERDICT_TEXT: Record<'passed' | 'failed' | 'checking', string> = { passed: 'Scenario passed', failed: 'Scenario failed', checking: 'Checking the result…' };

export const VERDICT_TONE: Record<'passed' | 'failed' | 'checking', 'green' | 'red' | 'blue'> = { passed: 'green', failed: 'red', checking: 'blue' };

/**
 * What the check of a run against the expected file says (TEAM-89), in words with `{name}`, and its
 * tone; what differs, or why nothing was compared, follows it (`check.differences`, the server's texts).
 */
export function checkSummary(check: Pick<E2eLibraryResultCheck, 'outcome' | 'expectedName'>): { phrase: string; vars: Record<string, string>; tone: 'green' | 'red' | 'amber' | 'blue' } {
  const vars = { name: check.expectedName };

  switch (check.outcome) {
    case null:
      return { phrase: 'Checking the result against the expected file {name}…', vars, tone: 'blue' };
    case 'matches':
      return { phrase: 'The result matches the expected file {name}', vars, tone: 'green' };
    case 'differs':
      return { phrase: 'The result differs from the expected file {name}:', vars, tone: 'red' };
    case 'missing':
      return { phrase: 'No result to compare with the expected file {name}:', vars, tone: 'red' };
    case 'unreadable':
      return { phrase: 'The result could not be compared with the expected file {name}:', vars, tone: 'amber' };
  }
}

/** How many steps of a run passed, of all of them. */
export function passedOf(steps: readonly Pick<E2eLibraryRunStep, 'status'>[]): { passed: number; total: number } {
  return { passed: steps.filter((step) => step.status === 'passed').length, total: steps.length };
}
