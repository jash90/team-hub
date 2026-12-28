import { useEffect, useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { IssueRow } from '../bindings/IssueRow.ts';
import type { Project } from '../bindings/Project.ts';
import { IssueInputs, type Ext } from '../components/issue-inputs.tsx';
import { PriorityPicker, SprintPicker, TypePicker, UserPicker, canEdit, openIssue } from '../components/issue-bits.tsx';
import { MarkdownEditor } from '../components/markdown.tsx';
import { NoProjects } from '../components/no-projects.tsx';
import { Button, Dialog, ErrorNote, Field, Picker, Skeleton, SkeletonGroup, Tabs, attempt, toast, useBusy } from '../components/ui.tsx';
import { epicTypesKey, loadEpics } from '../epics.ts';
import { t } from '../i18n/index.ts';
import { useModules } from '../modules.ts';
import { useRemote, useSession } from '../session.tsx';
import { defaultTypeId } from './default-type.ts';

type Draft = {
  summary: string;
  description: string;
  typeId: number | null;
  priority: number;
  assigneeId: number | null;
  sprintId: number | null;
  parentKey: string | null;
  points: string;
  labels: string;
  ext?: Ext;
};

const EMPTY: Draft = { summary: '', description: '', typeId: null, priority: 3, assigneeId: null, sprintId: null, parentKey: null, points: '', labels: '' };

/**
 * What was typed in a form closed without creating the issue: Back, Escape or a tap beside the
 * dialog must not cost a text. The next form starts with it; Cancel and creating the issue let it go.
 */
const NOTHING = { summary: '', description: '' };
let kept = NOTHING;

export type CreateDefaults = Partial<Pick<Draft, 'sprintId' | 'parentKey' | 'typeId'>> & { statusId?: number; onBoard?: boolean };

export function CreateIssueDialog({ projectKey, onClose, defaults }: { projectKey: string | null; onClose: () => void; defaults?: CreateDefaults }) {
  const { boot } = useSession();
  const projects = boot.projects.filter((project) => !project.archived && canEdit(project));
  const [key, setKey] = useState(projectKey && projects.some((project) => project.key === projectKey) ? projectKey : (projects[0]?.key ?? ''));
  const project = useRemote<Project | null>(() => (key ? api.get<Project>(`/api/projects/${key}`) : Promise.resolve(null)), [key]);
  const [draft, setDraft] = useState<Draft>({ ...EMPTY, ...kept, ...defaults });
  const [another, setAnother] = useState(false);
  const [busy, run] = useBusy();
  // Other ways of creating issues that modules offer, as tabs beside the form; not when the
  // dialog was opened for a place (a parent, a sprint, a column), which they would not keep.
  const offered = useModules().flatMap((module) => module.createModes ?? []);
  const modes = defaults ? [] : offered;
  const [modeId, setModeId] = useState('form');
  const mode = modes.find((candidate) => candidate.id === modeId) ?? null;
  const loaded = project.data ?? null;
  const type = loaded?.types.find((candidate) => candidate.id === draft.typeId);

  useEffect(() => {
    kept = { summary: draft.summary, description: draft.description };
  }, [draft.summary, draft.description]);

  function leave(): void {
    kept = NOTHING;
    onClose();
  }

  // A type, sprint or parent chosen for one project means nothing in another.
  useEffect(() => {
    if (!loaded) {
      return;
    }

    setDraft((current) => ({
      ...current,
      typeId: loaded.types.some((candidate) => candidate.id === current.typeId)
        ? current.typeId
        : defaultTypeId(loaded.types, Boolean(defaults?.parentKey)),
      sprintId: loaded.sprints.some((sprint) => sprint.id === current.sprintId) ? current.sprintId : null,
      parentKey: current.parentKey?.startsWith(`${loaded.key}-`) ? current.parentKey : null,
    }));
  }, [loaded?.id]);

  const epics = useRemote<IssueRow[]>(
    () => (loaded && type?.level === 'standard' ? loadEpics(loaded, { open: true }) : Promise.resolve([])),
    [loaded && epicTypesKey(loaded), loaded?.id, type?.level],
  );

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      const created = await api.post<IssueRow>('/api/issues', {
        projectKey: key,
        summary: draft.summary,
        description: draft.description,
        typeId: draft.typeId,
        priority: draft.priority,
        assigneeId: draft.assigneeId,
        sprintId: draft.sprintId,
        parentKey: draft.parentKey,
        statusId: defaults?.statusId,
        points: draft.points.trim() ? Number(draft.points.replace(',', '.')) : null,
        labels: draft.labels.split(/[\s,]+/).filter(Boolean),
        ext: draft.ext,
      });

      kept = NOTHING;

      // It is created, whatever becomes of this: sent once more, the form would create another.
      if (defaults?.onBoard && loaded?.boardMode === 'kanban' && loaded.kanbanBacklog && type?.level === 'standard') {
        await attempt(() => api.post(`/api/issues/${created.key}/move`, { onBoard: true }));
      }

      toast(t('{key} created', { key: created.key }));

      if (another) {
        setDraft({ ...draft, summary: '', description: '' });
      } else {
        onClose();
        openIssue(created.key);
      }
    });
  }

  function chooseProject(chosen: string): void {
    setKey(chosen);
    // The modules' values are those of the other project's fields.
    setDraft({ ...draft, ext: undefined });
  }

  return (
    <Dialog
      title={t('Create issue')}
      onClose={onClose}
      wide
      losesNothing
      footer={
        mode ? undefined : (
          <>
            <label className="check dialog-foot-left">
              <input type="checkbox" checked={another} onChange={(event) => setAnother(event.target.checked)} />
              <span>{t('Create another')}</span>
            </label>
            <Button onClick={leave}>{t('Cancel')}</Button>
            <Button variant="primary" type="submit" form="create-issue" disabled={busy || !loaded || !draft.summary.trim()}>
              {t('Create')}
            </Button>
          </>
        )
      }
    >
      {projects.length === 0 ? (
        <>{boot.projects.every((candidate) => candidate.archived) ? <NoProjects onLeave={onClose} /> : <p className="muted">{t('There is no project you can create issues in yet.')}</p>}</>
      ) : mode ? (
        <div className="form">
          <ModeTabs modes={modes} active={mode.id} onChange={setModeId} />
          {mode.render({ projectKey: key || null, onClose })}
        </div>
      ) : (
        <form id="create-issue" className="form" onSubmit={submit}>
          {modes.length > 0 && <ModeTabs modes={modes} active="form" onChange={setModeId} />}
          <div className="form-row">
            <Field label={t('Project')}>
              <Picker value={key} options={projects.map((candidate) => ({ value: candidate.key, label: `${candidate.name} (${candidate.key})` }))} onChange={chooseProject} />
            </Field>
            <Field label={t('Type')}>
              {loaded && draft.typeId !== null ? (
                <TypePicker project={loaded} value={draft.typeId} onChange={(typeId) => setDraft({ ...draft, typeId })} levels={draft.parentKey && type?.level === 'subtask' ? ['subtask'] : ['epic', 'standard']} />
              ) : project.error ? (
                <ErrorNote message={project.error} />
              ) : (
                <SkeletonGroup>
                  <Skeleton width="100%" height={32} />
                </SkeletonGroup>
              )}
            </Field>
          </div>
          <Field label={t('Summary')}>
            <input className="input" autoFocus required maxLength={255} value={draft.summary} onChange={(event) => setDraft({ ...draft, summary: event.target.value })} />
          </Field>
          <Field label={t('Description')}>
            <MarkdownEditor value={draft.description} onChange={(description) => setDraft({ ...draft, description })} rows={7} placeholder={t('What needs to happen, and how will we know it is done?')} />
          </Field>
          <div className="form-row">
            <Field label={t('Assignee')}>
              <UserPicker value={draft.assigneeId} onChange={(assigneeId) => setDraft({ ...draft, assigneeId })} />
            </Field>
            <Field label={t('Priority')}>
              <PriorityPicker value={draft.priority} onChange={(priority) => setDraft({ ...draft, priority })} />
            </Field>
          </div>
          {loaded && type?.level !== 'epic' && (
            <div className="form-row">
              {loaded.boardMode === 'scrum' && type?.level === 'standard' && (
                <Field label={t('Sprint')}>
                  <SprintPicker project={loaded} value={draft.sprintId} onChange={(sprintId) => setDraft({ ...draft, sprintId })} />
                </Field>
              )}
              {type?.level === 'standard' ? (
                <Field label={t('Epic')}>
                  <Picker
                    value={draft.parentKey}
                    options={[{ value: null, label: t('None') }, ...(epics.data ?? []).map((epic) => ({ value: epic.key as string | null, label: `${epic.key} ${epic.summary}` }))]}
                    onChange={(parentKey) => setDraft({ ...draft, parentKey })}
                  />
                </Field>
              ) : (
                <Field label={t('Parent')}>
                  <input className="input" value={draft.parentKey ?? ''} placeholder={`${loaded.key}-12`} onChange={(event) => setDraft({ ...draft, parentKey: event.target.value.trim() || null })} />
                </Field>
              )}
            </div>
          )}
          <div className="form-row">
            <Field label={t('Story points')}>
              <input className="input" inputMode="decimal" value={draft.points} onChange={(event) => setDraft({ ...draft, points: event.target.value })} />
            </Field>
            <Field label={t('Labels')} hint={t('Separated by spaces')}>
              <input className="input" value={draft.labels} onChange={(event) => setDraft({ ...draft, labels: event.target.value })} />
            </Field>
          </div>
          <IssueInputs projectKey={key} ext={draft.ext} onChange={(ext) => setDraft({ ...draft, ext })} />
        </form>
      )}
    </Dialog>
  );
}

function ModeTabs({ modes, active, onChange }: { modes: { id: string; label: () => string }[]; active: string; onChange: (id: string) => void }) {
  return <Tabs tabs={[{ id: 'form', label: t('Form') }, ...modes.map((mode) => ({ id: mode.id, label: mode.label() }))]} active={active} onChange={onChange} />;
}
