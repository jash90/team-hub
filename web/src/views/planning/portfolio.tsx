import { useState } from 'react';
import { api } from '../../api.ts';
import type { Project } from '../../bindings/Project.ts';
import { IssueKey } from '../../components/issue-bits.tsx';
import { Button, ErrorNote, useBusy } from '../../components/ui.tsx';
import { formatDateTime, t } from '../../i18n/index.ts';
import { useRemote, useSession } from '../../session.tsx';
import { deadlineAxis, workload, type Item, type Plan } from './model.ts';

type Scope = { items: Item[]; projects: Project[]; plans: Plan[]; reload: () => Promise<unknown> };

function Calendar({ project, plan, reload }: { project: Project; plan?: Plan; reload: Scope['reload'] }) {
  const [busy, run] = useBusy();
  return <details>
    <summary>{t('Capacity and SLA')}</summary>
    <form className="inline-form" onSubmit={(event) => {
      event.preventDefault();
      const data = new FormData(event.currentTarget);
      void run(async () => {
        await api.put('/api/planning/projects/' + project.id, {
          capacityMinutes: data.get('capacity') ? Number(data.get('capacity')) : null,
          responseMinutes: data.get('response') ? Number(data.get('response')) : null,
          opens: Number(data.get('opens')), closes: Number(data.get('closes')),
          holidays: String(data.get('holidays')).split(/[,\s]+/).filter(Boolean),
        });
        await reload();
      });
    }}>
      <label>{t('Capacity (min)')}<input className="input" type="number" min="1" name="capacity" defaultValue={plan?.capacityMinutes ?? ''} /></label>
      <label>{t('First response (min)')}<input className="input" type="number" min="1" name="response" defaultValue={plan?.responseMinutes ?? ''} /></label>
      <label>{t('Mon–Fri from (UTC)')}<input className="input" type="number" required min="0" max="23" name="opens" defaultValue={plan?.opens ?? 9} /></label>
      <label>{t('Until (UTC)')}<input className="input" type="number" required min="1" max="24" name="closes" defaultValue={plan?.closes ?? 17} /></label>
      <label>{t('Holidays')}<input className="input" name="holidays" placeholder="2027-01-01, 2027-12-25" defaultValue={plan?.holidays.join(', ')} /></label>
      <Button type="submit" disabled={busy}>{t('Save')}</Button>
    </form>
  </details>;
}

export function Portfolio({ items, projects, plans, reload }: Scope) {
  const axis = deadlineAxis(items);
  const ordered = [...items].sort((a, b) => (a.dueDate ?? '9999').localeCompare(b.dueDate ?? '9999'));
  const keys = new Map(items.map((item) => [item.id, item.key]));
  return <>
    {projects.map((project) => {
      const plan = plans.find((entry) => entry.projectId === project.id);
      const load = workload(items.filter((item) => item.projectId === project.id));
      return <section className="planning-row" key={project.id}>
        <strong>{project.name}</strong>
        <span>{load.minutes} / {plan?.capacityMinutes ?? '—'} min · {load.points} {t('Points')} · {t('Without time estimate')}: {load.missing}</span>
        {plan?.capacityMinutes && <progress max={plan.capacityMinutes} value={load.minutes} aria-label={project.name} />}
        {plan?.capacityMinutes && load.minutes > plan.capacityMinutes && <strong>{t('Over capacity')}</strong>}
        {project.role === 'admin' && <Calendar project={project} plan={plan} reload={reload} />}
      </section>;
    })}
    <h3>{t('Deadlines and dependencies')}</h3>
    {axis && <div className="deadline-scale"><time>{axis.first}</time><time>{axis.last}</time></div>}
    {ordered.map((item) => <div className="planning-row" key={item.id}>
      {axis && item.dueDate && <div className="deadline-track" aria-hidden="true">
        <span style={{ left: axis.position(item.dueDate) + '%' }} />
      </div>}
      <div><time>{item.dueDate ?? '—'}</time> · <IssueKey issue={item} /> {item.summary}
      {item.blocks.length > 0 && <strong> → {item.blocks.map((id) => keys.get(id)).join(', ')}</strong>}</div></div>)}
  </>;
}

type Update = { id: number; name: string; projects: number[]; ownerId: number | null; nextAt: string; createdAt: string; summary: string; health: string };

export function Initiatives({ projects }: { projects: Project[] }) {
  const { userById, user } = useSession();
  const updates = useRemote(() => api.get<Update[]>('/api/planning/initiatives'), []);
  const [busy, run] = useBusy();
  const [name, setName] = useState('');
  const [health, setHealth] = useState('green');
  const labels = { green: t('On track'), amber: t('At risk'), red: t('Blocked') };
  const names = new Map(projects.map((p) => [p.id, p.key]));
  const writable = projects.filter((p) => !p.archived && (p.role === 'admin' || p.role === 'member'));
  return <>
    {updates.error && <ErrorNote message={updates.error} />}
    {writable.length > 0 && <form className="planning-row" onSubmit={(event) => {
      event.preventDefault();
      const form = event.currentTarget;
      const data = new FormData(form);
      void run(async () => {
        await api.post('/api/planning/initiatives', { name, health, projects: writable.map((p) => p.id), summary: data.get('summary'), nextAt: new Date(String(data.get('next'))).toISOString() });
        form.reset();
        await updates.reload();
      });
    }}>
      <strong>{user.name} · {writable.map((p) => p.key).join(', ')}</strong>
      <label>{t('Initiative')}<input className="input" required value={name} onChange={(e) => setName(e.target.value)} /></label>
      <label>{t('Health')}<select className="input" value={health} onChange={(e) => setHealth(e.target.value)}>{Object.entries(labels).map(([key, title]) => <option key={key} value={key}>{title}</option>)}</select></label>
      <label>{t('Risk and next step')}<input className="input" required name="summary" /></label>
      <label>{t('Next reminder')}<input className="input" required type="datetime-local" name="next" /></label>
      <Button type="submit" disabled={busy}>{t('Publish update')}</Button>
    </form>}
    {updates.data?.filter((item) => item.projects.every((id) => names.has(id))).map((item) => <article key={item.id} className="planning-row">
      <strong>{item.name} · {labels[item.health as keyof typeof labels]} · {item.projects.map((id) => names.get(id)).join(', ')}</strong>
      <span>{userById(item.ownerId)?.name} · {formatDateTime(item.createdAt)}</span>
      <span>{item.summary}</span>
      <span>{t('Next reminder')} · {formatDateTime(item.nextAt)}</span>
      {item.ownerId === user.id && <Button onClick={() => setName(item.name)}>{t('Update')}</Button>}
    </article>)}
  </>;
}
