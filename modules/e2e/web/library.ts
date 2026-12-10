// The step library of a project (TEAM-84, `docs/e2e-jobs.md` → "The step library"): which steps of
// an exploration can be saved to it, what the save dialog proposes for each, the request it sends,
// how a step's `{{NAME}}` secrets are shown, and what a save says it did. Pure, so `node --test`
// checks it (`modules/e2e/tests/web/library.test.ts`); the screens are `library.tsx`.
import type { E2eLibraryMatch } from '@/bindings/E2eLibraryMatch.ts';
import type { E2eLibraryNotice } from '@/bindings/E2eLibraryNotice.ts';
import type { E2eLibraryNoticeKind } from '@/bindings/E2eLibraryNoticeKind.ts';
import type { E2eLibrarySimilar } from '@/bindings/E2eLibrarySimilar.ts';
import type { E2eLibraryStep } from '@/bindings/E2eLibraryStep.ts';
import type { E2eLibraryStepChoice } from '@/bindings/E2eLibraryStepChoice.ts';
import type { E2eLibraryStepInput } from '@/bindings/E2eLibraryStepInput.ts';

import type { ExplorationReport, ExploreStep } from './exploration.ts';

/** What can be saved to the library: each step that passed and has an instruction (as for a regression test). */
export function librarySources(report: ExplorationReport): ExploreStep[] {
  return report.steps.filter((step) => step.status === 'passed' && step.instruction.trim() !== '');
}

/** The steps the save dialog takes: those ticked on the report, else all that can be saved. */
export function stepsToSave(report: ExplorationReport, chosen: ReadonlySet<number>): ExploreStep[] {
  const sources = librarySources(report);
  const picked = sources.filter((step) => chosen.has(step.index));

  return picked.length > 0 ? picked : sources;
}

/** `skip` leaves the step out of the save: one of two alike steps of the same save (TEAM-93). */
export type Decision = 'existing' | 'merge' | 'new' | 'skip';

/**
 * What the person decided for one step of the exploration, and when merging the merged text and the
 * version of the step merged into it was written over (`targetVersion`), which the server refuses
 * once it is no longer the latest.
 */
export type StepDecision = { decision: Decision; targetStepId: number | null; title: string; instruction: string; targetVersion?: number };

/** The accounts whose password a text types, as e2e redacts it: `<secret:NAME.password>`. */
export function passwordAccounts(text: string): string[] {
  const names = [...text.matchAll(/<secret:([^\s<>]+)\.password>/g)].map((found) => found[1]);

  return [...new Set(names)];
}

/** The steps of the library a step can be used as or merged into: the alike ones, most alike first, then the login step. */
export function targetsOf(similar: E2eLibrarySimilar | undefined): E2eLibraryMatch[] {
  if (!similar) {
    return [];
  }

  const targets = [...similar.matches];

  if (similar.signIn && !targets.some((target) => target.stepId === similar.signIn?.stepId)) {
    targets.push(similar.signIn);
  }

  return targets;
}

/**
 * What the dialog proposes first: the login step for a step that types an account's password; the
 * most alike step of the library when there is one (no duplicate); else a step of its own.
 */
export function defaultDecision(step: ExploreStep, similar: E2eLibrarySimilar | undefined): StepDecision {
  const own = { title: step.title, instruction: step.instruction };

  if (similar?.signIn && passwordAccounts(`${step.title}\n${step.instruction}`).length > 0) {
    return { decision: 'existing', targetStepId: similar.signIn.stepId, ...own };
  }

  const best = similar?.matches[0];

  return best ? { decision: 'existing', targetStepId: best.stepId, ...own } : { decision: 'new', targetStepId: null, ...own };
}

/** The decision changed: merging starts from the text of the step merged into, saving as new from the step's own. */
export function decided(step: ExploreStep, earlier: StepDecision, decision: Decision, targets: E2eLibraryMatch[]): StepDecision {
  const targetStepId = decision === 'new' || decision === 'skip' ? null : (earlier.targetStepId ?? targets[0]?.stepId ?? null);

  return { ...withText(step, decision, targetStepId, targets), decision, targetStepId };
}

/** Another step of the library picked to use or merge into: a merge takes its text and version. */
export function retargeted(step: ExploreStep, earlier: StepDecision, targetStepId: number, targets: E2eLibraryMatch[]): StepDecision {
  return { ...withText(step, earlier.decision, targetStepId, targets), decision: earlier.decision, targetStepId };
}

function withText(step: ExploreStep, decision: Decision, targetStepId: number | null, targets: E2eLibraryMatch[]): Pick<StepDecision, 'title' | 'instruction' | 'targetVersion'> {
  const target = targets.find((candidate) => candidate.stepId === targetStepId);

  return decision === 'merge' && target ? { title: target.title, instruction: target.instruction, targetVersion: target.version } : { title: step.title, instruction: step.instruction };
}

/** Whether a decision can be sent: a step of the library picked to use or merge into, and a merge with its text. */
export function isComplete(decision: StepDecision): boolean {
  if (decision.decision === 'new' || decision.decision === 'skip') {
    return true;
  }

  return decision.targetStepId !== null && (decision.decision === 'existing' || (decision.title.trim() !== '' && decision.instruction.trim() !== ''));
}

/** What the dialog sends for one step (`POST /runs/{id}/library-steps`); nothing for a step left out. */
export function choiceOf(step: ExploreStep, decision: StepDecision): E2eLibraryStepChoice | null {
  switch (decision.decision) {
    case 'skip':
      return null;
    case 'existing':
      return { stepIndex: step.index, decision: 'existing', targetStepId: decision.targetStepId ?? undefined };
    case 'merge':
      return {
        stepIndex: step.index,
        decision: 'merge',
        targetStepId: decision.targetStepId ?? undefined,
        title: decision.title,
        instruction: decision.instruction,
        ...(decision.targetVersion === undefined ? {} : { targetVersion: decision.targetVersion }),
      };
    default:
      return { stepIndex: step.index, decision: 'new' };
  }
}

/** A part of a step's text: words as they are, or a secret it names (`{{NAME}}`), shown as a chip. */
export type Segment = { text: string } | { secret: string };

const REFERENCE = /\{\{([A-Za-z_][A-Za-z0-9_]{0,99})\}\}/g;

/** A step's text cut into its words and the secrets it names, in order. */
export function secretSegments(text: string): Segment[] {
  const segments: Segment[] = [];
  let at = 0;

  for (const found of text.matchAll(REFERENCE)) {
    const start = found.index ?? 0;

    if (start > at) {
      segments.push({ text: text.slice(at, start) });
    }

    segments.push({ secret: found[1] });
    at = start + found[0].length;
  }

  if (at < text.length) {
    segments.push({ text: text.slice(at) });
  }

  return segments;
}

/** The secrets a text names, each once. */
export function secretNamesIn(text: string): string[] {
  return [...new Set([...text.matchAll(REFERENCE)].map((found) => found[1]))];
}

/** The secrets a text names that the project does not have: a run of a scenario with one is refused. */
export function unknownSecrets(text: string, known: readonly string[]): string[] {
  return secretNamesIn(text).filter((name) => !known.includes(name));
}

/** What a save says it did, in words with `{name}` (and `{index}`, the step of the exploration). */
export const NOTICE_TEXT: Record<E2eLibraryNoticeKind, string> = {
  secret_marker: 'The hidden secret {name} is now written {{{name}}}',
  secret_value: 'The value of the secret {name} was replaced with {{{name}}}',
  unknown_secret: 'The project has no secret {name}: a scenario with {{{name}}} will not run until it does',
  sign_in: 'This step signs in as {name}: use the login step for that',
};

/** A notice in words: the phrase and its values (the name of a secret or an account, never a value). */
export function noticeText(notice: E2eLibraryNotice): [string, Record<string, string>] {
  return [NOTICE_TEXT[notice.kind], { name: notice.name }];
}

/** The notices a person should act on, not only take in: a run of the step would be refused, or the login step does it. */
export function isWarning(notice: E2eLibraryNotice): boolean {
  return notice.kind === 'unknown_secret' || notice.kind === 'sign_in';
}

/** A text as it is searched: lowercase, without diacritics (`ł` too), punctuation a space. */
export function folded(text: string): string {
  return text
    .toLowerCase()
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .replace(/ł/g, 'l')
    .replace(/[^\p{L}\p{N}]+/gu, ' ')
    .trim();
}

/** Whether every word of a search is in the step's title or instruction (as the server's `?q=` finds them). */
export function matchesSearch(step: Pick<E2eLibraryStep, 'title' | 'instruction'>, search: string): boolean {
  const text = folded(`${step.title}\n${step.instruction}`);

  return folded(search)
    .split(' ')
    .filter(Boolean)
    .every((word) => text.includes(word));
}

/**
 * The steps of the same save the step at position `at` is alike, before or after it, by their number
 * in the exploration, most alike first. The server lists only the ones before a step
 * (`alikeInRequest`, which counts from 0 in the order the steps were sent); a step after it that
 * lists this one is alike it too, so either of the two can be the one left out.
 */
export function alikeInSave(similar: readonly (E2eLibrarySimilar | undefined)[], at: number, steps: readonly Pick<ExploreStep, 'index'>[]): { index: number; score: number }[] {
  const earlier = (similar[at]?.alikeInRequest ?? []).map((alike) => ({ position: alike.index, score: alike.score }));
  const later = similar.flatMap((other, position) => {
    const alike = position > at ? other?.alikeInRequest.find((candidate) => candidate.index === at) : undefined;

    return alike ? [{ position, score: alike.score }] : [];
  });

  return [...earlier, ...later]
    .flatMap(({ position, score }) => {
      const step = steps[position];

      return step ? [{ index: step.index, score }] : [];
    })
    .sort((a, b) => b.score - a.score || a.index - b.index);
}

/** What a save sends: a choice for each step not left out. */
export function choicesOf(steps: readonly ExploreStep[], decisions: Readonly<Record<number, StepDecision>>): E2eLibraryStepChoice[] {
  return steps.flatMap((step) => {
    const decision = decisions[step.index];
    const choice = decision ? choiceOf(step, decision) : null;

    return choice ? [choice] : [];
  });
}

/** What the step editor sends: the text, and for a change the version of the step it was written over (`base`), which the server refuses once it is no longer the latest. */
export function stepBody(title: string, instruction: string, base: number | null): E2eLibraryStepInput {
  return base === null ? { title, instruction } : { title, instruction, version: base };
}

/** Whether someone saved another version of the step since the editor opened it at `base`. */
export function changedMeanwhile(step: Pick<E2eLibraryStep, 'version'> | null, base: number | null): boolean {
  return step !== null && base !== null && step.version !== base;
}

/**
 * What the library says of a step whose last use, in a scenario's run or an exploration, failed
 * (TEAM-29, `stale.rs`): the sentence and when; null for a step whose last use passed, or that no
 * use failed.
 */
export function staleNote(step: Pick<E2eLibraryStep, 'staleAt'>): [string, { date: string }] | null {
  return step.staleAt ? ['It failed the last time it was used, on {date}: the path may no longer work. The mark goes once a later use passes.', { date: step.staleAt }] : null;
}
