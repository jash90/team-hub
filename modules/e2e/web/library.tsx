// The step library of a project (TEAM-84): the "Library" tab of the Tests page, where its steps are
// found, written, changed (each change a version, any of which comes back as the newest) and
// deleted; and the dialog of an exploration's report that saves its steps to it without duplicates.
import { useEffect, useMemo, useState, type FormEvent } from 'react';

import { api, errorMessage } from '@/api.ts';
import type { E2eLibrary } from '@/bindings/E2eLibrary.ts';
import type { E2eLibraryFromRun } from '@/bindings/E2eLibraryFromRun.ts';
import type { E2eLibraryNotice } from '@/bindings/E2eLibraryNotice.ts';
import type { E2eLibraryRevision } from '@/bindings/E2eLibraryRevision.ts';
import type { E2eLibrarySaved } from '@/bindings/E2eLibrarySaved.ts';
import type { E2eLibrarySimilar } from '@/bindings/E2eLibrarySimilar.ts';
import type { E2eLibraryStep } from '@/bindings/E2eLibraryStep.ts';
import type { E2eRun } from '@/bindings/E2eRun.ts';
import type { Project } from '@/bindings/Project.ts';
import { Button, ConfirmDialog, Dialog, Empty, ErrorNote, Field, SkeletonRows, Tag, nameShown, toast, useBusy } from '@/components/ui.tsx';
import { countOf, formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link } from '@/router.tsx';
import { useRemote } from '@/session.tsx';

import type { ExploreStep } from './exploration.ts';
import {
  alikeInSave,
  changedMeanwhile,
  choicesOf,
  decided,
  defaultDecision,
  isComplete,
  isWarning,
  matchesSearch,
  noticeText,
  retargeted,
  secretNamesIn,
  secretSegments,
  staleNote,
  stepBody,
  targetsOf,
  unknownSecrets,
  type Decision,
  type StepDecision,
} from './library.ts';
import { BASE, runPath } from './shared.tsx';

const libraryPath = (projectKey: string) => `${BASE}/projects/${encodeURIComponent(projectKey)}/library/steps`;

/** A step's text with the secrets it names as chips: `{{NAME}}` is typed in, never shown, by a run. */
export function SecretText({ text, known }: { text: string; known?: readonly string[] }) {
  return (
    <>
      {secretSegments(text).map((segment, index) =>
        'secret' in segment ? (
          <span
            key={index}
            className={known && !known.includes(segment.secret) ? 'e2e-secret-chip e2e-secret-chip-unknown' : 'e2e-secret-chip'}
            title={known && !known.includes(segment.secret) ? t('The project has no secret {name}', { name: segment.secret }) : t('The secret {name}, typed in without being shown', { name: segment.secret })}
          >
            {segment.secret}
          </span>
        ) : (
          <span key={index}>{segment.text}</span>
        ),
      )}
    </>
  );
}

/** What a save did to the text, or should be known of it, each in a toast. */
export function tellNotices(notices: E2eLibraryNotice[]): void {
  for (const notice of notices) {
    const [phrase, vars] = noticeText(notice);
    const text = t(phrase, vars);

    toast(notice.stepIndex === null ? text : `${t('Step {index}', { index: notice.stepIndex })}: ${text}`, isWarning(notice) ? 'error' : 'info');
  }
}

/** The warnings of a step's text being written: the title and instruction that name a secret, with
 * it as a chip, unknown secrets, and what a secret typed into a plain field shows. */
export function SecretWarnings({ title, instruction, known }: { title: string; instruction: string; known: readonly string[] }) {
  const text = `${title}\n${instruction}`;
  const unknown = unknownSecrets(text, known);

  if (secretNamesIn(text).length === 0) {
    return null;
  }

  return (
    <div className="e2e-library-warnings">
      {[title, instruction]
        .filter((part) => secretNamesIn(part).length > 0)
        .map((part, index) => (
          <p key={index} className="muted">
            <SecretText text={part} known={known} />
          </p>
        ))}
      {unknown.length > 0 && <p className="e2e-library-warning">{t('The project has no secret {names}: a scenario with it will not run until a project administrator adds it.', { names: unknown.join(', ') })}</p>}
      <p className="muted">{t('A secret typed into a plain text field shows in screenshots and the recording.')}</p>
    </div>
  );
}

/**
 * Writes a new step, or changes one (`step`, as it is now): the change is a new version of the
 * version the editor opened at. When someone saved another version meanwhile, the server refuses
 * the change (409) and the editor stays open with the text written, and says so before that too.
 */
function StepEditor({ projectKey, step, known, onClose }: { projectKey: string; step: E2eLibraryStep | null; known: readonly string[]; onClose: () => void }) {
  const [title, setTitle] = useState(step?.title ?? '');
  const [instruction, setInstruction] = useState(step?.instruction ?? '');
  // The version the text is written over: the step's at opening, not the one a live change brings.
  const [base] = useState(step?.version ?? null);
  const [busy, run] = useBusy();

  function submit(event: FormEvent) {
    event.preventDefault();

    void run(async () => {
      const body = stepBody(title, instruction, step ? base : null);
      const saved = step ? await api.put<E2eLibrarySaved>(`${BASE}/library/steps/${step.id}`, body) : await api.post<E2eLibrarySaved>(libraryPath(projectKey), body);
      tellNotices(saved.notices);
      onClose();
    });
  }

  return (
    <Dialog
      title={step ? t('Change the step') : t('New step')}
      wide
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="e2e-library-step-form" disabled={busy || title.trim() === '' || instruction.trim() === ''}>
            {t('Save')}
          </Button>
        </>
      }
    >
      <form id="e2e-library-step-form" className="form" onSubmit={submit}>
        {step?.kind === 'sign_in' && <p className="muted">{t('The login step signs in as the test account a scenario names, with its user name and password.')}</p>}
        {step?.kind === 'upload' && <p className="muted">{t('The upload step uploads the test file a scenario names; the runner puts it in fixtures/ of the suite, and the agent is told its path.')}</p>}
        {step && changedMeanwhile(step, base) && (
          <p className="e2e-library-warning">{t('Someone saved version {version} of this step meanwhile: your change would be refused. Copy your text, close the editor and open the step again.', { version: step.version })}</p>
        )}
        {step && step.usedIn > 0 && (
          <p className="e2e-library-warning">
            {step.usedIn === 1
              ? t('Used in 1 scenario: a change applies to it from its next run.')
              : t('Used in {count} scenarios: a change applies to each of them from its next run.', { count: step.usedIn })}
          </p>
        )}
        <Field label={t('Title')}>
          <input className="input" value={title} maxLength={200} aria-label={t('Title')} onChange={(event) => setTitle(event.target.value)} />
        </Field>
        <Field label={t('Instruction')} hint={t('What the agent does, in plain words. Write a secret of the project as {{NAME}}: it is typed in without the model seeing it.')}>
          <textarea className="input" rows={4} value={instruction} maxLength={2000} aria-label={t('Instruction')} onChange={(event) => setInstruction(event.target.value)} />
        </Field>
        <SecretWarnings title={title} instruction={instruction} known={known} />
      </form>
    </Dialog>
  );
}

/** Every version of a step, newest first; an older one comes back as the newest. */
function StepHistory({ step, canEdit, onClose }: { step: E2eLibraryStep; canEdit: boolean; onClose: () => void }) {
  const revisions = useRemote(() => api.get<E2eLibraryRevision[]>(`${BASE}/library/steps/${step.id}/revisions`), [step.id, step.version]);
  const [busy, run] = useBusy();

  function restore(revision: E2eLibraryRevision): void {
    void run(async () => {
      const saved = await api.put<E2eLibrarySaved>(`${BASE}/library/steps/${step.id}`, { title: revision.title, instruction: revision.instruction, version: step.version });
      tellNotices(saved.notices);
      onClose();
    }, t('Version {version} is the newest again', { version: revision.version }));
  }

  return (
    <Dialog title={t('History of “{title}”', { title: step.title })} wide onClose={onClose} losesNothing>
      {revisions.error && <ErrorNote message={revisions.error} />}
      {!revisions.data && !revisions.error && <SkeletonRows rows={3} />}
      <ol className="e2e-library-history">
        {(revisions.data ?? []).map((revision) => (
          <li key={revision.version} className="e2e-library-revision">
            <header className="e2e-library-revision-head">
              <Tag tone={revision.version === step.version ? 'blue' : 'neutral'}>{t('version {version}', { version: revision.version })}</Tag>
              <span className="muted" title={formatDateTime(revision.createdAt)}>
                {[revision.author ? nameShown(revision.author) : t('team-hub'), timeAgo(revision.createdAt)].join(' · ')}
              </span>
              {canEdit && revision.version !== step.version && (
                <Button size="sm" icon="refresh" disabled={busy} onClick={() => restore(revision)}>
                  {t('Restore')}
                </Button>
              )}
            </header>
            <strong>{revision.title}</strong>
            <p className="muted">
              <SecretText text={revision.instruction} />
            </p>
          </li>
        ))}
      </ol>
    </Dialog>
  );
}

/**
 * The mark of a step whose last use failed (TEAM-29): "stale", saying when, with the run of that use
 * while it is kept. Gone once a later use passes.
 */
export function StaleMark({ step, projectKey }: { step: Pick<E2eLibraryStep, 'staleAt' | 'staleRunId'>; projectKey: string }) {
  const note = staleNote(step);

  if (!note) {
    return null;
  }

  const text = t(note[0], { date: formatDateTime(note[1].date) });

  return (
    <span className="e2e-library-stale">
      <Tag tone="amber" title={text}>
        {t('stale')}
      </Tag>
      {step.staleRunId !== null && (
        <Link href={runPath(projectKey, step.staleRunId)} title={text}>
          {t('failed run')}
        </Link>
      )}
    </span>
  );
}

export function StepRow({
  step,
  projectKey,
  known,
  canEdit,
  onEdit,
  onHistory,
  onDelete,
}: {
  step: E2eLibraryStep;
  projectKey: string;
  known: readonly string[];
  canEdit: boolean;
  onEdit: () => void;
  onHistory: () => void;
  onDelete: () => void;
}) {
  return (
    <li className="e2e-library-step">
      <header className="e2e-library-step-head">
        {step.kind === 'sign_in' && <Tag tone="purple">{t('login step')}</Tag>}
        {step.kind === 'upload' && <Tag tone="purple">{t('upload step')}</Tag>}
        <strong className="e2e-library-step-title">{step.title}</strong>
        <StaleMark step={step} projectKey={projectKey} />
        <span className="muted">
          {[t('version {version}', { version: step.version }), step.usedIn === 1 ? t('used in 1 scenario') : step.usedIn > 0 ? t('used in {count} scenarios', { count: step.usedIn }) : '', step.updatedBy && nameShown(step.updatedBy), timeAgo(step.updatedAt)]
            .filter(Boolean)
            .join(' · ')}
        </span>
        <span className="e2e-library-step-actions">
          <Button size="sm" variant="ghost" icon="history" onClick={onHistory}>
            {t('History')}
          </Button>
          {canEdit && (
            <Button size="sm" variant="ghost" icon="edit" onClick={onEdit}>
              {t('Edit')}
            </Button>
          )}
          {canEdit && step.kind === 'act' && (
            <Button size="sm" variant="ghost" icon="trash" aria-label={t('Delete “{title}”', { title: step.title })} onClick={onDelete} />
          )}
        </span>
      </header>
      <p className="muted">
        <SecretText text={step.instruction} known={known} />
      </p>
    </li>
  );
}

/** The project's step library: its steps, a search, and for those who edit it, writing, changing and deleting. */
export function LibraryView({ project }: { project: Project }) {
  const library = useRemote(() => api.get<E2eLibrary>(libraryPath(project.key)), [project.key], (event) => event.projectId === project.id && event.kind === 'e2e.library');
  const [search, setSearch] = useState('');
  const [editing, setEditing] = useState<E2eLibraryStep | 'new' | null>(null);
  const [history, setHistory] = useState<E2eLibraryStep | null>(null);
  const [deleting, setDeleting] = useState<E2eLibraryStep | null>(null);
  const steps = useMemo(() => (library.data?.steps ?? []).filter((step) => matchesSearch(step, search)), [library.data, search]);

  if (!library.data) {
    return library.error ? <ErrorNote message={library.error} /> : <SkeletonRows rows={4} />;
  }

  const { canEdit, secretNames } = library.data;
  // A dialog shows the step as it is now, also after a change elsewhere.
  const current = (step: E2eLibraryStep) => library.data?.steps.find((candidate) => candidate.id === step.id) ?? step;

  return (
    <section className="panel" aria-label={t('Library')}>
      <header className="panel-head">
        <h2>{t('Step library')}</h2>
        <span className="tab-count">{library.data.steps.length}</span>
        <input className="input e2e-library-search" type="search" value={search} placeholder={t('Search steps')} aria-label={t('Search steps')} onChange={(event) => setSearch(event.target.value)} />
        {canEdit && (
          <Button size="sm" icon="plus" onClick={() => setEditing('new')}>
            {t('New step')}
          </Button>
        )}
      </header>
      <p className="muted panel-empty">{t('Steps saved from explorations, without duplicates. A change to a step is a new version of it; the history keeps every one.')}</p>
      {steps.length === 0 ? (
        <Empty icon="search" title={t('No step found')} />
      ) : (
        <ol className="e2e-library-steps">
          {steps.map((step) => (
            <StepRow
              key={step.id}
              step={step}
              projectKey={project.key}
              known={secretNames}
              canEdit={canEdit}
              onEdit={() => setEditing(step)}
              onHistory={() => setHistory(step)}
              onDelete={() => setDeleting(step)}
            />
          ))}
        </ol>
      )}
      {editing && <StepEditor projectKey={project.key} step={editing === 'new' ? null : current(editing)} known={secretNames} onClose={() => setEditing(null)} />}
      {history && <StepHistory step={current(history)} canEdit={canEdit} onClose={() => setHistory(null)} />}
      {deleting && (
        <ConfirmDialog
          title={t('Delete “{title}”?', { title: deleting.title })}
          body={
            current(deleting).usedIn === 1
              ? t('Used in 1 scenario: take it out of that scenario before deleting it.')
              : current(deleting).usedIn > 0
                ? t('Used in {count} scenarios: take it out of each of them before deleting it.', { count: current(deleting).usedIn })
                : t('The step and every version of it go from the library.')
          }
          confirm={t('Delete')}
          danger
          onConfirm={async () => {
            await api.del(`${BASE}/library/steps/${deleting.id}`);
            setDeleting(null);
          }}
          onClose={() => setDeleting(null)}
        />
      )}
    </section>
  );
}

// ---------- saving the steps of an exploration ----------

const DECISION_TEXT: Record<Decision, string> = { existing: 'Use the existing step', merge: 'Merge', new: 'Save as new', skip: 'Leave it out' };

export function ChoiceCard({
  step,
  similar,
  alike,
  known,
  decision,
  onChange,
}: {
  step: ExploreStep;
  similar: E2eLibrarySimilar | undefined;
  /** The steps of the same save it is alike (`alikeInSave`). */
  alike: { index: number; score: number }[];
  known: readonly string[];
  decision: StepDecision;
  onChange: (decision: StepDecision) => void;
}) {
  const targets = targetsOf(similar);
  const name = `e2e-library-decision-${step.index}`;
  // Leaving a step out is offered for one alike another of the same save.
  const options: Decision[] = alike.length > 0 || decision.decision === 'skip' ? ['existing', 'merge', 'new', 'skip'] : ['existing', 'merge', 'new'];

  return (
    <li className="e2e-library-choice">
      <header className="e2e-library-step-head">
        <span className="e2e-explore-step-number">{step.index}</span>
        <strong>{step.title || t('Step {index}', { index: step.index })}</strong>
      </header>
      <p className="muted">{step.instruction}</p>
      {alike.map((other) => (
        <p key={other.index} className="e2e-library-warning">
          {t('Like step {index} of this save ({percent}% alike): save one of them, or both if they differ.', { index: other.index, percent: Math.round(other.score * 100) })}
        </p>
      ))}
      {targets.length === 0 ? (
        <p className="muted">{t('Nothing like it is in the library yet.')}</p>
      ) : (
        <fieldset className="e2e-scenario-pick">
          <legend>{t('Like it in the library')}</legend>
          {targets.map((target) => (
            <label key={target.stepId} className="e2e-scenario-option">
              <input
                type="radio"
                name={`${name}-target`}
                checked={decision.targetStepId === target.stepId}
                disabled={decision.decision === 'new'}
                onChange={() => onChange(retargeted(step, decision, target.stepId, targets))}
              />
              {similar?.signIn?.stepId === target.stepId && <Tag tone="purple">{t('login step')}</Tag>}
              <span>{target.title}</span>
              <span className="muted">{t('{percent}% alike', { percent: Math.round(target.score * 100) })}</span>
            </label>
          ))}
        </fieldset>
      )}
      <div className="e2e-library-decisions" role="radiogroup" aria-label={t('What to do with step {index}', { index: step.index })}>
        {options.map((option) => (
          <label key={option} className="e2e-scenario-option">
            <input
              type="radio"
              name={name}
              checked={decision.decision === option}
              disabled={(option === 'existing' || option === 'merge') && targets.length === 0}
              onChange={() => onChange(decided(step, decision, option, targets))}
            />
            <span>{t(DECISION_TEXT[option])}</span>
          </label>
        ))}
      </div>
      {decision.decision === 'merge' && (
        <div className="form">
          <Field label={t('Merged title')}>
            <input className="input" value={decision.title} maxLength={200} aria-label={t('Merged title')} onChange={(event) => onChange({ ...decision, title: event.target.value })} />
          </Field>
          <Field label={t('Merged instruction')}>
            <textarea className="input" rows={3} value={decision.instruction} maxLength={2000} aria-label={t('Merged instruction')} onChange={(event) => onChange({ ...decision, instruction: event.target.value })} />
          </Field>
          <SecretWarnings title={decision.title} instruction={decision.instruction} known={known} />
        </div>
      )}
    </li>
  );
}

/**
 * Saves steps of an exploration to the project's library: for each, the steps of the library like
 * it, and whether to use one of them, merge into one (a new version of it, with the text written
 * here), or save it as a step of its own. All of them go in one request, saved together or not at all.
 */
export function SaveToLibraryDialog({ run, projectKey, steps, onClose }: { run: E2eRun; projectKey: string; steps: ExploreStep[]; onClose: () => void }) {
  const [similar, setSimilar] = useState<E2eLibrarySimilar[] | null>(null);
  // The project's secret names, for the warnings of a merged text.
  const [known, setKnown] = useState<readonly string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [decisions, setDecisions] = useState<Record<number, StepDecision>>({});
  const [busy, start] = useBusy();

  useEffect(() => {
    let current = true;

    Promise.all([api.post<E2eLibrarySimilar[]>(`${libraryPath(projectKey)}/similar`, steps.map((step) => ({ title: step.title, instruction: step.instruction }))), api.get<E2eLibrary>(libraryPath(projectKey))])
      .then(([found, library]) => {
        if (current) {
          setKnown(library.secretNames);
          setSimilar(found);
          setDecisions(Object.fromEntries(steps.map((step, index) => [step.index, defaultDecision(step, found[index])])));
        }
      })
      .catch((failure: unknown) => current && setError(errorMessage(failure)));

    return () => {
      current = false;
    };
  }, [projectKey, steps]);

  const choices = choicesOf(steps, decisions);
  // At least one step is saved: leaving all of them out is cancelling.
  const ready = similar !== null && steps.every((step) => decisions[step.index] && isComplete(decisions[step.index])) && choices.length > 0;

  function submit(event: FormEvent) {
    event.preventDefault();

    void start(async () => {
      const saved = await api.post<E2eLibraryFromRun>(`${BASE}/runs/${run.id}/library-steps`, choices);
      toast(saved.saved.length === 1 ? t('1 step is in the library') : t('{count} steps are in the library', { count: saved.saved.length }));
      tellNotices(saved.notices);
      onClose();
    });
  }

  return (
    <Dialog
      title={t('Save steps to the library')}
      wide
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="e2e-library-save-form" disabled={busy || !ready}>
            {t('Save {steps}', { steps: countOf(similar ? choices.length : steps.length, 'step', 'steps') })}
          </Button>
        </>
      }
    >
      <form id="e2e-library-save-form" className="form" onSubmit={submit}>
        <p className="muted">{t('A step like one the library has already is used as it is, or merged into it as its new version, rather than saved twice.')}</p>
        {error && <ErrorNote message={translateServer(error)} />}
        {!similar && !error && <SkeletonRows rows={steps.length} />}
        {similar && (
          <ol className="e2e-library-choices">
            {steps.map((step, index) => (
              <ChoiceCard
                key={step.index}
                step={step}
                similar={similar[index]}
                alike={alikeInSave(similar, index, steps)}
                known={known}
                decision={decisions[step.index] ?? defaultDecision(step, similar[index])}
                onChange={(decision) => setDecisions((earlier) => ({ ...earlier, [step.index]: decision }))}
              />
            ))}
          </ol>
        )}
      </form>
    </Dialog>
  );
}
