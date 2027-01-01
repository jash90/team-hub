import { useState, type FormEvent } from 'react';

import { api } from '@/api.ts';
import type { AgentRun } from '@/bindings/AgentRun.ts';
import type { IssueRow } from '@/bindings/IssueRow.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { canEdit } from '@/components/issue-bits.tsx';
import { Button, Dialog, ErrorNote, Field, Picker, useBusy } from '@/components/ui.tsx';
import { epicTypesKey, loadEpics } from '@/epics.ts';
import { t } from '@/i18n/index.ts';
import { useRemote, useSession } from '@/session.tsx';

import { incomplete, requestFor, VerificationFields, type Verification } from './verification.tsx';
import { activityProvider } from './activities.ts';
import { ModelPicker } from './model-picker.tsx';
import { BASE, RunCard, useAgentSettings, useProviderModels } from './runs.tsx';
import { SettingsMessage } from './settings-link.tsx';

const MAX_TEXT = 8000;

/** What the form starts with: a project, and when a run is done again, its epic and text. */
export type IntakeStart = { projectKey: string | null; parentKey?: string | null; instructions?: string };

/**
 * A description handed to the agent, which proposes the issues it makes, or names the ones that
 * already exist. Once started, the form becomes the run, so what the agent does is seen here.
 */
export function IntakeForm({ start, onClose }: { start: IntakeStart; onClose: () => void }) {
  const { boot } = useSession();
  const settings = useAgentSettings();
  const projects = boot.projects.filter((project) => !project.archived && canEdit(project) && !project.disabledModules.includes('agents'));
  const [key, setKey] = useState(start.projectKey && projects.some((project) => project.key === start.projectKey) ? start.projectKey : (projects[0]?.key ?? ''));
  const project = useRemote<Project | null>(() => (key ? api.get<Project>(`/api/projects/${key}`) : Promise.resolve(null)), [key]);
  const loaded = project.data?.key === key ? project.data : null;
  const epics = useRemote<IssueRow[]>(() => (loaded ? loadEpics(loaded, { open: true }) : Promise.resolve([])), [loaded && epicTypesKey(loaded), loaded?.id]);
  const [parentKey, setParentKey] = useState<string | null>(start.parentKey ?? null);
  const [verification, verify] = useState<Verification | null>(null);
  const [text, setText] = useState(start.instructions ?? '');
  const [model, setModel] = useState<string | null>(null);
  const [started, setStarted] = useState<AgentRun | null>(null);
  const [busy, run] = useBusy();
  const server = settings.data;
  // The provider and model of turning a description into issues (TEAM-12): its own, or the default.
  const asks = server ? activityProvider(server, 'intake') : undefined;
  const offered = useProviderModels(asks?.provider.id, asks?.provider.apiUrl, asks?.provider.models ?? []);
  // Why the server would refuse the run now; the form says so instead of failing on "Start".
  const refusal = !server || !asks
    ? null
    : !asks.provider.keyConfigured
      ? t('The server has no model key yet. An administrator sets one in Settings → AI agents.')
      : !asks.ready
        ? t('This month’s spending cap is used up, so nothing more can be handed to the agent until next month, or until an administrator raises the cap in Settings → AI agents.')
        : server.serverKinds.includes('intake')
          ? null
          : t('Turning a description into issues is switched off. An administrator turns it on in Settings → AI agents.');

  function submit(event: FormEvent): void {
    event.preventDefault();
    if (incomplete(verification)) return;

    void run(async () => {
      setStarted(await api.post<AgentRun>(`${BASE}/projects/${key}/runs`, { kind: 'intake', instructions: text, model, parentKey, verification: requestFor(verification) }));
    }, t('Handed to the agent'));
  }

  if (started) {
    return (
      <div className="form">
        <RunCard
          run={started}
          canDecide
          settings={server}
          open
          onRedo={(next) => {
            setText(next.instructions);
            setParentKey(next.parentKey);
            setStarted(null);
          }}
        />
        <div className="agents-intake-actions">
          <Button
            onClick={() => {
              verify(null);
              setText('');
              setStarted(null);
            }}
          >
            {t('Describe something else')}
          </Button>
          <Button variant="primary" onClick={onClose}>
            {t('Close')}
          </Button>
        </div>
      </div>
    );
  }

  if (projects.length === 0) {
    return <p className="muted">{t('There is no project you can create issues in yet.')}</p>;
  }

  return (
    <form className="form" onSubmit={submit}>
      <p className="muted">{t('The agent looks for issues that already cover it, then proposes an epic with its issues, or a single issue. Nothing is created until you approve it, and you can change it first.')}</p>
      {refusal && (
        <p className="agents-hold">
          <Icon name="alert" size={14} />
          <SettingsMessage text={refusal} beside />
        </p>
      )}
      <div className="form-row">
        <Field label={t('Project')}>
          <Picker
            value={key}
            options={projects.map((candidate) => ({ value: candidate.key, label: `${candidate.name} (${candidate.key})` }))}
            onChange={(next) => {
              verify(null);
              setKey(next);
              setParentKey(null);
            }}
          />
        </Field>
        <Field label={t('Under the epic')} hint={t('Optional: the issues go under an epic that exists.')}>
          <Picker
            value={parentKey}
            options={[{ value: null as string | null, label: t('A new epic, if it needs one') }, ...(epics.data ?? []).map((epic) => ({ value: epic.key as string | null, label: `${epic.key} ${epic.summary}` }))]}
            onChange={setParentKey}
          />
        </Field>
      </div>
      <Field label={t('What needs doing?')} hint={t('{count} of {max} characters', { count: text.length, max: MAX_TEXT })}>
        <textarea
          className="input"
          rows={9}
          autoFocus
          maxLength={MAX_TEXT}
          value={text}
          placeholder={t('Write it as you would tell a colleague: what is wrong or wanted, for whom, and how you will know it is done.')}
          onChange={(event) => setText(event.target.value)}
        />
      </Field>
      <VerificationFields projectKey={key} query={text} value={verification} onChange={verify} />
      {server && (
        <Field label={t('Model')} hint={asks && asks.provider.id !== server.provider ? t('{provider}, as set for this activity in Settings → AI agents.', { provider: asks.provider.name }) : undefined}>
          <ModelPicker
            provider={asks?.provider.id ?? server.provider}
            models={offered.models}
            value={model}
            orgDefault={asks?.model ?? server.defaultModel}
            defaultLabel={asks?.own ? t('This activity’s default') : undefined}
            onChange={setModel}
            onRefresh={offered.refresh}
            refreshing={offered.refreshing}
            refreshNote={offered.note}
            label={t('Model')}
          />
          {offered.error && <ErrorNote message={offered.error} />}
        </Field>
      )}
      <div className="agents-intake-actions">
        <Button onClick={onClose}>{t('Cancel')}</Button>
        <Button variant="primary" type="submit" icon="play" disabled={busy || incomplete(verification) || !key || !text.trim() || !server || refusal !== null}>
          {t('Hand to the agent')}
        </Button>
      </div>
    </form>
  );
}

/** The same form in a dialog of its own, for the agents' page. */
export function IntakeDialog({ start, onClose }: { start: IntakeStart; onClose: () => void }) {
  return (
    <Dialog title={t('New from description')} onClose={onClose} wide>
      <IntakeForm start={start} onClose={onClose} />
    </Dialog>
  );
}
