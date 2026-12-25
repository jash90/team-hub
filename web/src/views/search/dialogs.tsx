import { useRef, useState } from 'react';

import { api } from '../../api.ts';
import type { Project } from '../../bindings/Project.ts';
import type { SavedFilter } from '../../bindings/SavedFilter.ts';
import type { TypeLevel } from '../../bindings/TypeLevel.ts';
import { IssueInputs, type Ext } from '../../components/issue-inputs.tsx';
import { PRIORITIES, UserPicker } from '../../components/issue-bits.tsx';
import { AskButton, Button, Dialog, Field, Picker, toast, useBusy } from '../../components/ui.tsx';
import { epicTypesKey, loadEpics } from '../../epics.ts';
import { countOf, t } from '../../i18n/index.ts';
import { translateServer } from '../../i18n/server.ts';
import { useRemote } from '../../session.tsx';

export function SaveFilterDialog({ query, existing, onClose, onDone }: { query: string; existing: SavedFilter[]; onClose: () => void; onDone: () => void }) {
  const [name, setName] = useState('');
  const [shared, setShared] = useState(false);
  const [busy, run] = useBusy();

  return (
    <Dialog
      title={t('Save filter')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button
            variant="primary"
            disabled={busy || !name.trim()}
            onClick={() =>
              void run(async () => {
                await api.post('/api/filters', { name, query, shared });
                onDone();
                onClose();
              }, t('Filter saved'))
            }
          >
            {t('Save')}
          </Button>
        </>
      }
    >
      <div className="form">
        <Field label={t('Name')}>
          <input className="input" autoFocus value={name} onChange={(event) => setName(event.target.value)} />
        </Field>
        <Field label={t('Query')}>
          <code className="code-block">{query}</code>
        </Field>
        <label className="check">
          <input type="checkbox" checked={shared} onChange={(event) => setShared(event.target.checked)} />
          <span>{t('Share with everyone')}</span>
        </label>
        {existing.length > 0 && (
          <div>
            <span className="field-label">{t('Your filters')}</span>
            {existing.map((filter) => (
              <div key={filter.id} className="list-row">
                <span>{filter.name}</span>
                <AskButton
                  size="sm"
                  variant="ghost"
                  icon="trash"
                  aria-label={t('Delete')}
                  question={{ title: t('Delete “{name}”?', { name: filter.name }), body: t('The filter is removed for good, also for those it is shared with. The issues it finds stay.'), confirm: t('Delete') }}
                  onConfirm={async () => {
                    await api.del(`/api/filters/${filter.id}`);
                    onDone();
                  }}
                />
              </div>
            ))}
          </div>
        )}
      </div>
    </Dialog>
  );
}

type Outcome = { key: string; error: string | null };

/** Comma-separated labels, each once. */
function labelList(text: string): string[] {
  return Array.from(new Set(text.split(',').map((label) => label.trim()).filter(Boolean)));
}

export function BulkDialog({
  keys,
  project,
  levels = [],
  onClose,
  onDone,
}: {
  keys: string[];
  project: Project | undefined;
  projects: number;
  /** The levels of the selected issues' types, where known: an epic is set on standard issues only. */
  levels?: TypeLevel[];
  onClose: () => void;
  /** Called after a change lands; after a move or delete it gets the keys that were left as they were. */
  onDone: (refused?: string[]) => void;
}) {
  const [assignee, setAssignee] = useState<number | null | undefined>(undefined);
  const [statusId, setStatusId] = useState<number | null>(null);
  const [priority, setPriority] = useState<number | null>(null);
  const [sprintId, setSprintId] = useState<number | null | undefined>(undefined);
  const [parentKey, setParentKey] = useState<string | null | undefined>(undefined);
  const [versionId, setVersionId] = useState<number | null | undefined>(undefined);
  // `undefined` leaves the date alone; an empty string clears it.
  const [dueDate, setDueDate] = useState<string | undefined>(undefined);
  const [addLabels, setAddLabels] = useState('');
  const [removeLabels, setRemoveLabels] = useState('');
  const [addComponent, setAddComponent] = useState<number | null>(null);
  const [removeComponent, setRemoveComponent] = useState<number | null>(null);
  const [ext, setExt] = useState<Ext | undefined>(undefined);
  const [deleting, setDeleting] = useState(false);
  const [failed, setFailed] = useState<Outcome[]>([]);
  const [busy, run] = useBusy();
  const form = useRef<HTMLDivElement>(null);
  const epicApplies = levels.every((level) => level === 'standard');
  const patch = {
    ...(assignee !== undefined ? { assigneeId: assignee } : {}),
    ...(statusId !== null ? { statusId } : {}),
    ...(priority !== null ? { priority } : {}),
    ...(sprintId !== undefined ? { sprintId } : {}),
    ...(parentKey !== undefined ? { parentKey } : {}),
    ...(versionId !== undefined ? { versionId } : {}),
    ...(dueDate !== undefined ? { dueDate: dueDate || null } : {}),
    ...(ext ? { ext } : {}),
  };
  const sets = {
    ...(labelList(addLabels).length > 0 ? { addLabels: labelList(addLabels) } : {}),
    ...(labelList(removeLabels).length > 0 ? { removeLabels: labelList(removeLabels) } : {}),
    ...(addComponent !== null ? { addComponentIds: [addComponent] } : {}),
    ...(removeComponent !== null ? { removeComponentIds: [removeComponent] } : {}),
  };
  const changes = Object.keys(patch).length + Object.keys(sets).length;

  function apply(): void {
    // A date with a part missing reads as none, which would take it off every issue.
    const unfinished = form.current?.querySelector<HTMLInputElement>('input:invalid');

    if (unfinished) {
      unfinished.reportValidity();
      return;
    }

    void run(async () => {
      await api.post('/api/issues/bulk', { keys, patch, ...sets });
      toast(t('{issues} changed', { issues: countOf(keys.length, 'issue', 'issues') }));
      onDone();
      onClose();
    });
  }

  /** Deletes or moves each issue on its own; the ones that could not are listed with why. */
  function each(action: 'delete' | 'board' | 'backlog'): void {
    void run(async () => {
      const { results } = await api.post<{ results: Outcome[] }>('/api/issues/bulk-each', { keys, action });
      const refused = results.filter((result) => result.error !== null);
      const done = results.length - refused.length;

      if (done > 0) {
        const issues = countOf(done, 'issue', 'issues');
        toast(action === 'delete' ? t('{issues} deleted', { issues }) : t('{issues} moved', { issues }));
        onDone(refused.map((result) => result.key));
      }

      setDeleting(false);
      setFailed(refused);

      if (refused.length === 0) {
        onClose();
      }
    });
  }

  if (deleting) {
    return (
      <Dialog
        title={t('Delete {issues}?', { issues: countOf(keys.length, 'issue', 'issues') })}
        onClose={() => setDeleting(false)}
        footer={
          <>
            <Button onClick={() => setDeleting(false)}>{t('Cancel')}</Button>
            <Button variant="danger" disabled={busy} onClick={() => each('delete')}>
              {t('Delete')}
            </Button>
          </>
        }
      >
        <p>{t('These issues are deleted with their comments, history and attachments. An issue you may not delete is left as it is.')}</p>
        <p className="mono">{keys.join(', ')}</p>
      </Dialog>
    );
  }

  return (
    <Dialog
      title={t('Change {issues}', { issues: countOf(keys.length, 'issue', 'issues') })}
      onClose={onClose}
      wide
      footer={
        <>
          <Button variant="danger" className="dialog-foot-left" disabled={busy} onClick={() => setDeleting(true)}>
            {t('Delete…')}
          </Button>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" disabled={busy || changes === 0} onClick={apply}>
            {t('Apply')}
          </Button>
        </>
      }
    >
      <div className="form bulk-form" ref={form}>
        {failed.length > 0 && (
          <div className="bulk-failed">
            <strong>{t('Left as they were:')}</strong>
            {failed.map((outcome) => (
              <span key={outcome.key}>
                <span className="mono">{outcome.key}</span>: {translateServer(outcome.error ?? '')}
              </span>
            ))}
          </div>
        )}
        <p className="muted">{t('Only the fields you set here change. Either every issue changes or none does.')}</p>
        <Field label={t('Assignee')}>
          {assignee === undefined ? (
            <Button onClick={() => setAssignee(null)}>{t('Change…')}</Button>
          ) : (
            <UserPicker value={assignee} onChange={setAssignee} />
          )}
        </Field>
        <Field label={t('Priority')}>
          <Picker value={priority} options={[{ value: null as number | null, label: t('Leave as is') }, ...PRIORITIES.map((item) => ({ value: item.value as number | null, label: t(item.name) }))]} onChange={setPriority} />
        </Field>
        <Field label={t('Due date')}>
          {dueDate === undefined ? (
            <Button onClick={() => setDueDate('')}>{t('Change…')}</Button>
          ) : (
            <span className="inline-form">
              <input type="date" className="input" aria-label={t('Due date')} value={dueDate} onChange={(event) => setDueDate(event.target.value)} />
              {!dueDate && <span className="muted">{t('Empty removes the due date.')}</span>}
            </span>
          )}
        </Field>
        <Field label={t('Add labels')} hint={t('Separated by commas; labels already there stay.')}>
          <input className="input" list="bulk-labels" value={addLabels} onChange={(event) => setAddLabels(event.target.value)} />
        </Field>
        <Field label={t('Remove labels')}>
          <input className="input" list="bulk-labels" value={removeLabels} onChange={(event) => setRemoveLabels(event.target.value)} />
        </Field>
        {project && (
          <datalist id="bulk-labels">
            {project.labels.map((label) => (
              <option key={label} value={label} />
            ))}
          </datalist>
        )}
        {project ? (
          <>
            <Field label={t('Status')}>
              <Picker value={statusId} options={[{ value: null as number | null, label: t('Leave as is') }, ...project.statuses.map((status) => ({ value: status.id as number | null, label: status.name }))]} onChange={setStatusId} />
            </Field>
            {epicApplies ? (
              <EpicField project={project} value={parentKey} onChange={setParentKey} />
            ) : (
              <Field label={t('Epic')}>
                <span className="muted">{t('Only stories, tasks and bugs get an epic: the selection has epics or subtasks.')}</span>
              </Field>
            )}
            {project.components.length > 0 && (
              <>
                <Field label={t('Add component')}>
                  <Picker value={addComponent} options={[{ value: null as number | null, label: t('Leave as is') }, ...project.components.map((component) => ({ value: component.id as number | null, label: component.name }))]} onChange={setAddComponent} />
                </Field>
                <Field label={t('Remove component')}>
                  <Picker value={removeComponent} options={[{ value: null as number | null, label: t('Leave as is') }, ...project.components.map((component) => ({ value: component.id as number | null, label: component.name }))]} onChange={setRemoveComponent} />
                </Field>
              </>
            )}
            <Field label={t('Fix version')}>
              <Picker
                value={versionId === undefined ? -1 : versionId}
                options={[
                  { value: -1 as number | null, label: t('Leave as is') },
                  { value: null, label: t('None') },
                  ...project.versions.filter((version) => !version.archived && !version.released).map((version) => ({ value: version.id as number | null, label: version.name })),
                ]}
                onChange={(value) => setVersionId(value === -1 ? undefined : value)}
              />
            </Field>
            {project.boardMode === 'scrum' && (
              <Field label={t('Sprint')}>
                <Picker
                  value={sprintId === undefined ? -1 : sprintId}
                  options={[
                    { value: -1 as number | null, label: t('Leave as is') },
                    { value: null, label: t('Backlog') },
                    ...project.sprints.filter((sprint) => sprint.state !== 'closed').map((sprint) => ({ value: sprint.id as number | null, label: sprint.name })),
                  ]}
                  onChange={(value) => setSprintId(value === -1 ? undefined : value)}
                />
              </Field>
            )}
            <IssueInputs projectKey={project.key} ext={ext} onChange={setExt} bulk />
          </>
        ) : (
          <p className="muted">{t('Status, sprint, epic and version can be changed when all selected issues are in one project.')}</p>
        )}
        {project?.boardMode === 'kanban' && project.kanbanBacklog && (
          <Field label={t('Board')} hint={t('Each issue moves on its own; an epic or subtask stays where it is.')}>
            <span className="inline-form">
              <Button disabled={busy} onClick={() => each('board')}>
                {t('Put on the board')}
              </Button>
              <Button disabled={busy} onClick={() => each('backlog')}>
                {t('Back to the backlog')}
              </Button>
            </span>
          </Field>
        )}
      </div>
    </Dialog>
  );
}

/** The epic for every selected issue: left as is, none, or one of the project's epics. */
function EpicField({ project, value, onChange }: { project: Project; value: string | null | undefined; onChange: (value: string | null | undefined) => void }) {
  const epics = useRemote(() => loadEpics(project), [project.key, epicTypesKey(project)]);
  const keep = '';

  return (
    <Field label={t('Epic')}>
      <Picker
        value={value === undefined ? keep : value}
        options={[
          { value: keep as string | null, label: t('Leave as is') },
          { value: null, label: t('None') },
          ...(epics.data ?? []).map((epic) => ({ value: epic.key as string | null, label: `${epic.key} ${epic.summary}` })),
        ]}
        onChange={(next) => onChange(next === keep ? undefined : next)}
      />
    </Field>
  );
}
