import { useState, type FormEvent } from 'react';

import { api } from '../../api.ts';
import type { Project } from '../../bindings/Project.ts';
import { ExamplesCardView } from '../../components/examples-banner.tsx';
import { UserPicker } from '../../components/issue-bits.tsx';
import { RemoveExamplesDialog } from '../../components/project-examples.tsx';
import { Button, ConfirmDialog, Dialog, Field, Picker, useBusy } from '../../components/ui.tsx';
import { countOf, t } from '../../i18n/index.ts';
import { navigate } from '../../router.tsx';
import { useSession } from '../../session.tsx';
import { Card, useChange } from './parts.tsx';

/** The same as `hub_core::keys::DEFAULT_BRANCH_PATTERN`. */
const DEFAULT_BRANCH_PATTERN = '{type}/{key}-{summary}';

export function General({ project }: { project: Project }) {
  const change = useChange();
  const [form, setForm] = useState({ name: project.name, description: project.description, branchPattern: project.branchPattern });
  const [archiving, setArchiving] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [removingExamples, setRemovingExamples] = useState(false);

  function submit(event: FormEvent): void {
    event.preventDefault();
    void change(() => api.patch(`/api/projects/${project.key}`, form), t('Saved'));
  }

  return (
    <>
      <Card title={t('Details')}>
        <form className="form" onSubmit={submit}>
          <Field label={t('Name')}>
            <input className="input" required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} />
          </Field>
          <Field label={t('Description')}>
            <textarea className="input" rows={2} value={form.description} onChange={(event) => setForm({ ...form, description: event.target.value })} />
          </Field>
          <div className="form-row">
            <Field label={t('Project lead')}>
              <UserPicker value={project.leadId} allowNone={false} onChange={(leadId) => void change(() => api.patch(`/api/projects/${project.key}`, { leadId }))} />
            </Field>
            <Field label={t('How the team works')}>
              <Picker
                value={project.boardMode}
                onChange={(boardMode) => void change(() => api.patch(`/api/projects/${project.key}`, { boardMode }))}
                options={[
                  { value: 'scrum', label: 'Scrum' },
                  { value: 'kanban', label: 'Kanban' },
                ]}
              />
            </Field>
          </div>
          {project.boardMode === 'kanban' && (
            <label className="check">
              <input type="checkbox" checked={project.kanbanBacklog} onChange={(event) => void change(() => api.patch(`/api/projects/${project.key}`, { kanbanBacklog: event.target.checked }))} />
              <span>{t('Backlog: the board shows only the issues put on it. Where changes go to Jira, its board decides.')}</span>
            </label>
          )}
          <Field
            label={t('Branch name')}
            hint={t('{type} is feature, fix for a bug or epic; {key} is the issue key, which links the code to the issue; {summary} is its summary. Empty: {pattern}.', {
              type: '{type}',
              key: '{key}',
              summary: '{summary}',
              pattern: DEFAULT_BRANCH_PATTERN,
            })}
          >
            <input className="input mono" value={form.branchPattern} placeholder={DEFAULT_BRANCH_PATTERN} onChange={(event) => setForm({ ...form, branchPattern: event.target.value })} />
          </Field>
          <label className="check">
            <input type="checkbox" checked={project.isPrivate} onChange={(event) => void change(() => api.patch(`/api/projects/${project.key}`, { isPrivate: event.target.checked }))} />
            <span>{t('Private: only members can see it')}</span>
          </label>
          <div>
            <Button variant="primary" type="submit">
              {t('Save')}
            </Button>
          </div>
        </form>
      </Card>
      <ExamplesCardView count={project.exampleCount} onRemove={() => setRemovingExamples(true)} />
      {removingExamples && <RemoveExamplesDialog project={project} onClose={() => setRemovingExamples(false)} />}
      <Card title={t('Archive')} lead={t('An archived project can be read as before but disappears from the list of projects, pickers and “My work”.')}>
        <Button variant={project.archived ? 'default' : 'danger'} onClick={() => (project.archived ? void change(() => api.patch(`/api/projects/${project.key}`, { archived: false })) : setArchiving(true))}>
          {project.archived ? t('Restore project') : t('Archive project')}
        </Button>
      </Card>
      <Card title={t('Delete')} lead={t('Deletes the project with everything in it, for good. Nothing is deleted in Jira, GitHub or Confluence.')}>
        <Button variant="danger" onClick={() => setDeleting(true)}>
          {t('Delete project')}
        </Button>
      </Card>
      {deleting && <DeleteDialog project={project} onClose={() => setDeleting(false)} />}
      {archiving && (
        <ConfirmDialog
          title={t('Archive {name}?', { name: project.name })}
          body={t('Nothing is deleted; the project can be restored here at any time.')}
          confirm={t('Archive project')}
          danger
          onClose={() => setArchiving(false)}
          onConfirm={async () => {
            let archived = false;
            await change(async () => {
              await api.patch(`/api/projects/${project.key}`, { archived: true });
              archived = true;
            });

            if (archived) {
              navigate('/projects');
            }
          }}
        />
      )}
    </>
  );
}

// The key has to be typed: this cannot be taken back.
function DeleteDialog({ project, onClose }: { project: Project; onClose: () => void }) {
  const { refresh } = useSession();
  const [typed, setTyped] = useState('');
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      await api.del(`/api/projects/${project.key}?confirm=${encodeURIComponent(typed.trim())}`);
      navigate('/projects');
      await refresh();
    });
  }

  return (
    <Dialog
      title={t('Delete {name}?', { name: project.name })}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="danger" type="submit" form="delete-project" disabled={busy || typed.trim() !== project.key}>
            {t('Delete project')}
          </Button>
        </>
      }
    >
      <form id="delete-project" className="form" onSubmit={submit}>
        <p>
          {countOf(project.issueCount, 'issue', 'issues')}. {t('Comments, work logs, attachments, sprints, releases, test and agent runs and the project’s wiki spaces go too. This cannot be undone.')}
        </p>
        <Field label={t('Type {key} to confirm', { key: project.key })}>
          <input className="input input-mono" autoFocus value={typed} onChange={(event) => setTyped(event.target.value)} />
        </Field>
      </form>
    </Dialog>
  );
}
