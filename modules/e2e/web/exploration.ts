// What a run's page says of an exploration (`e2e explore`): the report's `run.explore` as the run
// keeps it (`E2eRunDetail.explore`, `docs/e2e-jobs.md` → "Exploring the app"), read defensively,
// since it is the framework's record as it came. Pure, so `node --test` checks it
// (`modules/e2e/tests/web/explore.test.ts`). The findings themselves are shown in TEAM-28.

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
 * (`E2eRunResult.exploration`, which an older server leaves out).
 */
export function canFileBug(result: { exploration?: boolean }, run: { explored: boolean }): boolean {
  return !run.explored && !result.exploration;
}
