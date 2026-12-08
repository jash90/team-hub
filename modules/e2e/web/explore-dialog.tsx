// “Explore the app”: a member types a goal, and a runner explores the app at the project's address
// toward it with `e2e explore`, then sends the report back to the project (`docs/e2e-jobs.md` →
// "Exploring the app"). The address is the project's setting; the goal is all a member types.

import { useState, type FormEvent } from 'react';

import { api } from '@/api.ts';
import type { E2eJob } from '@/bindings/E2eJob.ts';
import type { E2eSettings } from '@/bindings/E2eSettings.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, Dialog, Field, useBusy } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { Link, navigate } from '@/router.tsx';

import { canEdit } from './jobs.tsx';
import { BASE, jobPath } from './shared.tsx';

/** As much as `e2e explore` takes for a goal. */
export const GOAL_MAX = 2000;

/** Why nothing can be explored yet, or null when an exploration can start. */
export function exploreBlocker(settings: E2eSettings): string | null {
  if (settings.repo === null && settings.projectRepo === null) {
    return t('No repository is set for this project’s tests.');
  }

  if (settings.appUrl === null) {
    return t('No app to explore is set for this project.');
  }

  return null;
}

/** Whether a typed goal can be sent: some text, not too long, and nothing e2e takes for an option. */
export function goalProblem(goal: string): string | null {
  const text = goal.trim();

  if (text === '') {
    return t('Say what the exploration is to find out.');
  }

  if (text.length > GOAL_MAX) {
    return t('At most {count} characters.', { count: GOAL_MAX });
  }

  if (text.startsWith('-')) {
    return t('The goal cannot start with -.');
  }

  return null;
}

function ExploreDialog({ project, settings, onClose }: { project: Project; settings: E2eSettings; onClose: () => void }) {
  const [goal, setGoal] = useState('');
  const [touched, setTouched] = useState(false);
  const [busy, run] = useBusy();
  const problem = goalProblem(goal);

  function submit(event: FormEvent): void {
    event.preventDefault();
    setTouched(true);

    if (problem) {
      return;
    }

    void run(async () => {
      const job = await api.post<E2eJob>(`${BASE}/projects/${project.key}/jobs`, { kind: 'explore', goal: goal.trim() });

      onClose();
      navigate(jobPath(project.key, job.id));
    });
  }

  return (
    <Dialog
      title={t('Explore the app')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" icon="play" type="submit" form="e2e-explore-form" disabled={busy || (touched && problem !== null)}>
            {t('Start exploring')}
          </Button>
        </>
      }
    >
      <form id="e2e-explore-form" className="form" onSubmit={submit}>
        <p className="muted">
          {t('A runner opens {url} and an AI agent explores it toward your goal, then reports what it found, with the steps to reproduce each finding.', { url: settings.appUrl ?? '' })}
        </p>
        <Field label={t('Goal')} hint={touched && problem ? problem : t('What to explore and how, in a sentence or a few: a page, a flow, or the whole app. Add limits right here, such as “stop before paying”.')}>
          <textarea
            className="input"
            rows={4}
            maxLength={GOAL_MAX}
            autoFocus
            value={goal}
            placeholder={t('Explore the checkout like a first-time buyer and report anything off; stop before paying')}
            aria-label={t('Goal')}
            onChange={(event) => setGoal(event.target.value)}
          />
        </Field>
        <p className="e2e-hold">
          <Icon name="alert" size={14} />
          {t('The agent clicks freely and can change data: explore a test or staging copy, not production. The video is not masked.')}
        </p>
      </form>
    </Dialog>
  );
}

/** The button that starts an exploration, with why it cannot when something is missing. */
export function ExploreButton({ project, settings }: { project: Project; settings: E2eSettings | undefined }) {
  const [open, setOpen] = useState(false);

  if (!canEdit(project) || !settings) {
    return null;
  }

  const blocker = exploreBlocker(settings);

  return (
    <span className="e2e-run-tests">
      {blocker && settings.appUrl === null && (settings.repo !== null || settings.projectRepo !== null) && (
        <span className="muted e2e-run-tests-why">
          {project.role === 'admin' ? <Link href={`/p/${project.key}/settings/e2e`}>{t('Set the app to explore')}</Link> : t('A project administrator sets the app to explore in the project’s settings.')}
        </span>
      )}
      <Button icon="search" disabled={blocker !== null} title={blocker ?? undefined} onClick={() => setOpen(true)}>
        {t('Explore the app')}
      </Button>
      {open && <ExploreDialog project={project} settings={settings} onClose={() => setOpen(false)} />}
    </span>
  );
}
