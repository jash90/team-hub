import { useState } from 'react';
import { api, errorMessage } from '../../api.ts';
import type { ProjectSummary } from '../../bindings/ProjectSummary.ts';
import type { StatusCategory } from '../../bindings/StatusCategory.ts';
import { canEdit, categoryLabel } from '../../components/issue-bits.tsx';
import { Button, ConfirmDialog, ErrorNote, Field } from '../../components/ui.tsx';
import { t } from '../../i18n/index.ts';
import { setParam } from '../../router.tsx';
import { useRemote, useSession } from '../../session.tsx';

type Task = { id: number; summary: string; description: string; state: StatusCategory; readers: number[]; ownerId: number };

export function Restricted({ scope }: { scope: string | null }) {
  const { boot } = useSession();
  const projects = boot.projects.filter((p) => !scope || p.key === scope);
  const [id, select] = useState(projects[0]?.id);
  const project = projects.find((p) => p.id === id);
  return <div className="view view-narrow">
    <header className="view-head"><h1>{t('Restricted tasks')}</h1>
      <Button onClick={() => setParam('view', null)}>{t('Back to search')}</Button>
    </header>
    <p>{t('Only the author and selected readers with project access can see these tasks. They stay out of search, exports and automations.')}</p>
    <Field label={t('Project')}>
      <select className="input" value={id} onChange={(e) => select(Number(e.target.value))}>
        {projects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
      </select>
    </Field>
    {project && <RestrictedList key={project.id} project={project} />}
  </div>;
}

function RestrictedList({ project }: { project: ProjectSummary }) {
  const { boot, user } = useSession();
  const url = '/api/restricted/' + project.id;
  const list = useRemote(() => api.get<Task[]>(url), [url]);
  const [editing, edit] = useState<Task | null>(null);
  const [removing, remove] = useState<Task | null>(null);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState('');
  const editable = canEdit(project) && !project.archived;
  const people = boot.users.filter((person) => person.id !== user.id && person.active && !person.former);
  if (list.error) return <ErrorNote message={list.error} />;
  return <>
    {editable && <form key={editing?.id ?? 'new'} className="planning-row" onSubmit={async (event) => {
      event.preventDefault();
      if (busy) return;
      const form = event.currentTarget;
      const data = new FormData(form);
      setBusy(true);
      setFailure('');
      try {
        await api.post(url, { id: editing?.id, summary: data.get('summary'), description: data.get('description'), state: data.get('state'), readers: data.getAll('reader').map(Number) });
        form.reset();
        edit(null);
        await list.reload();
      } catch (error) {
        setFailure(errorMessage(error));
      } finally {
        setBusy(false);
      }
    }}>
      <Field label={t('Summary')}><input className="input" name="summary" defaultValue={editing?.summary} required autoComplete="off" /></Field>
      <Field label={t('Description')}><textarea className="input" name="description" defaultValue={editing?.description} autoComplete="off" /></Field>
      <Field label={t('Status')}><select name="state" className="input" defaultValue={editing?.state}>
        {(['todo','in_progress','done'] as const).map((state) => <option key={state} value={state}>{categoryLabel(state)}</option>)}
      </select></Field>
      <details>
        <summary>{t('Readers')}</summary>
        {people.map((p) => <label key={p.id} className="check"><input type="checkbox" name="reader" value={p.id} defaultChecked={editing?.readers.includes(p.id)} /> {p.name}</label>)}
      </details>
      {failure && <ErrorNote message={failure} />}
      <div className="inline-form">
        <Button type="submit" variant="primary" disabled={busy}>{editing ? t('Save') : t('Create restricted task')}</Button>
        {editing && <Button disabled={busy} onClick={() => edit(null)}>{t('Cancel')}</Button>}
      </div>
    </form>}
    {list.data?.map((task) => <article key={task.id} className="planning-row">
      <strong>{task.summary} · {categoryLabel(task.state)}</strong>
      <span>{task.description}</span>
      {editable && user.id === task.ownerId && <div className="inline-form">
        <Button disabled={busy} onClick={() => edit(task)}>{t('Edit')}</Button>
        <Button disabled={busy} onClick={() => remove(task)}>{t('Delete')}</Button>
      </div>}
    </article>)}
    {removing && <ConfirmDialog title={t('Delete')} body={removing.summary} confirm={t('Delete')} danger onClose={() => remove(null)} onConfirm={async () => {
      await api.del(url + '/' + removing.id);
      if (editing?.id === removing.id) edit(null);
      await list.reload();
    }} />}
  </>;
}
