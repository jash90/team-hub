// Scenarios from an exploration (TEAM-30, `docs/e2e-jobs.md` → "Scenarios from an exploration"):
// what the report offers to make tests of, what it picks first, and how a scenarios job is told.
// The person picks in the dialog ("Create scenarios"), a selection of its own: the findings' ticks on
// the report stay for "Create issues", so neither action changes what the other files.
import type { E2eJob } from '@/bindings/E2eJob.ts';
import type { E2eScenarioJob } from '@/bindings/E2eScenarioJob.ts';
import type { E2eScenarioRequest } from '@/bindings/E2eScenarioRequest.ts';
import type { E2eScenarioVerdict } from '@/bindings/E2eScenarioVerdict.ts';

import type { ExplorationReport, ExploreFinding, ExploreStep } from './exploration.ts';

/** What can become a test: each step that passed and has an instruction to replay, and each finding. */
export function scenarioSources(report: ExplorationReport): { steps: ExploreStep[]; findings: ExploreFinding[] } {
  return { steps: report.steps.filter((step) => step.status === 'passed' && step.instruction.trim() !== ''), findings: report.findings };
}

/** A choice of steps (by index) and findings (by key). */
export type ScenarioChoice = { steps: ReadonlySet<number>; findings: ReadonlySet<string> };

/** What the dialog ticks first: every step that worked, and every finding of kind issue (a defect, not a cosmetic warning). */
export function defaultChoice(report: ExplorationReport): ScenarioChoice {
  const { steps, findings } = scenarioSources(report);

  return { steps: new Set(steps.map((step) => step.index)), findings: new Set(findings.filter((finding) => finding.kind === 'issue').map((finding) => finding.key)) };
}

/** The steps chosen with `index` ticked or unticked. */
export function toggledStep(chosen: ReadonlySet<number>, index: number): Set<number> {
  const next = new Set(chosen);

  if (!next.delete(index)) {
    next.add(index);
  }

  return next;
}

export function choiceCount(choice: ScenarioChoice): number {
  return choice.steps.size + choice.findings.size;
}

/**
 * What “Verify” adds for tests verified on the person's Claude subscription (TEAM-163): the desktop
 * app that verifies them, where the model comes from, and the Claude model typed (its default when
 * empty). Nothing without such an app: any runner that fits, on the organization's key, as before.
 */
export function claudeVerifyPayload(runnerId: string | null, model: string, defaultModel: string): { onRunner?: string; modelSource?: 'claude-login'; model?: string } {
  return runnerId === null ? {} : { onRunner: runnerId, modelSource: 'claude-login', model: model.trim() === '' ? defaultModel : model.trim() };
}

/** The request a choice and a folder make, steps in their order. */
export function scenarioRequest(choice: ScenarioChoice, folder: string): E2eScenarioRequest {
  return { steps: [...choice.steps].sort((a, b) => a - b), findings: [...choice.findings], folder: folder.trim() };
}

export const VERDICT_TEXT: Record<E2eScenarioVerdict, string> = { pending: 'not verified yet', verified: 'verified', rejected: 'left out', inconclusive: 'to verify again' };
export const VERDICT_TONE: Record<E2eScenarioVerdict, 'green' | 'neutral' | 'amber'> = { pending: 'neutral', verified: 'green', rejected: 'amber', inconclusive: 'neutral' };

/** Where a scenarios job is, in words and the values they take: verifying, verified k of n, the pull request, or why there is none. */
export function scenarioState(scenarios: Pick<E2eScenarioJob, 'tests' | 'pullRequestState' | 'pullRequestNumber'> & { job: Pick<E2eJob, 'state'> }): [string, Record<string, string | number>] {
  const verified = scenarios.tests.filter((test) => test.verdict === 'verified').length;
  const total = scenarios.tests.length;

  if (scenarios.job.state === 'queued' || scenarios.job.state === 'claimed' || scenarios.job.state === 'running') {
    return total === 1 ? ['Verifying 1 test on a runner', {}] : ['Verifying {count} tests on a runner', { count: total }];
  }

  if (scenarios.job.state === 'cancelled') {
    return ['Cancelled', {}];
  }

  if (scenarios.job.state === 'failed') {
    return ['The verification failed', {}];
  }

  switch (scenarios.pullRequestState) {
    case 'opened':
      return ['{verified} of {total} verified · pull request #{number}', { verified, total, number: scenarios.pullRequestNumber ?? 0 }];
    case 'opening':
      return ['{verified} of {total} verified · opening the pull request', { verified, total }];
    case 'none':
      return ['None of {total} verified: no pull request', { total }];
    case 'failed':
      return ['{verified} of {total} verified · no pull request', { verified, total }];
    default:
      return ['{verified} of {total} verified', { verified, total }];
  }
}
