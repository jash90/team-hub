import { useState } from 'react';
import { api } from '../../api.ts';
import { localDay } from '../../calendar.ts';
import { canEdit } from '../../components/issue-bits.tsx';
import { AskButton, Button, ErrorNote, useBusy } from '../../components/ui.tsx';
import { formatMinutes, t } from '../../i18n/index.ts';
import { Link } from '../../router.tsx';
import { useRemote, useSession } from '../../session.tsx';
import { csv, timesheet, weekOf } from './model.ts';
import { EntryDialog } from './time-entry.tsx';
import { availableActions, logDay, visibleLogs, type Action, type Scope, type TimeEntry, type WeekData } from './time-model.ts';
import { TimerBar, useTimer } from './time-timer.tsx';
import type { Timer } from './time-clock.ts';
import './time.css';

const states = { submitted: 'Submitted', approved: 'Approved', locked: 'Locked', rejected: 'Rejected' };
const actions = { submit: 'Submit week', withdraw: 'Withdraw submission', approve: 'Approve week', reject: 'Reject week', lock: 'Lock week', reopen: 'Reopen week' };

export function TimeSheet({ items }: { items?: { key: string }[] }) {
  const { boot, userById, user } = useSession();
  const [week, setWeek] = useState(weekOf(localDay()));
  const [zone, setZone] = useState(() => Intl.DateTimeFormat().resolvedOptions().timeZone);
  const [zones] = useState(() => [...new Set([zone, 'UTC', ...(Intl.supportedValuesOf?.('timeZone') ?? [])])]);
  const [scope, setScope] = useState<Scope>(items ? 'filter' : 'mine');
  const [editor, edit] = useState<{ entry?: TimeEntry; tracked?: Timer } | null>(null);
  const [busy, run] = useBusy();
  const clock = useTimer();
  const mine = scope === 'mine';
  const result = useRemote(() => api.get<WeekData>('/api/timesheets?week=' + week + '&mine=' + mine), [week, mine],
    (event) => ['worklog.added', 'issue.updated', 'timesheet.updated'].includes(event.kind), 30000);
  const keys = new Set(items?.map((item) => item.key));
  const logs = visibleLogs(result.data?.logs ?? [], scope, keys, user.id);
  const { days, groups, entries } = timesheet(logs, week, zone);
  const today = logDay(new Date().toISOString(), zone);
  const person = (id: number | null) => userById(id)?.name ?? '—';
  const header = [t('Person'), t('Project'), ...days, t('Total'), t('Billable')];
  const rows = groups.map(({ user, project, minutes, billable }) => [person(user), project, ...minutes, minutes.reduce((a, b) => a + b, 0), billable]);
  const download = () => {
    const link = document.createElement('a');
    link.download = 'timesheet-' + week + '.csv';
    link.href = URL.createObjectURL(new Blob([csv([header, ...rows])], { type: 'text/csv;charset=utf-8' }));
    link.click();
    URL.revokeObjectURL(link.href);
  };
  const approvals = scope !== 'filter' && zone === 'UTC';
  const project = (id: number) => boot.projects.find((item) => item.id === id);
  const period = (projectId: number, userId: number | null) =>
    result.data?.periods.find((p) => projectId === p.projectId && userId === p.userId)?.state;
  const act = (projectId: number, userId: number | null, action: Action) => void run(async () => {
    await api.post('/api/timesheets', { week, projectId, userId, action });
    await result.reload();
  });
  return <section className="time-sheet">
    <div className="time-actions">
      <label>{t('Show time for')} <select className="input" value={scope} onChange={(e) => setScope(e.target.value as Scope)}>
        {items && <option value="filter">{t('Filtered issues')}</option>}
        <option value="mine">{t('My time')}</option>
        <option value="team">{t('Team time')}</option>
      </select></label>
      <label>{t('Week of')} <input className="input" type="date" value={week} onChange={(e) => { if (e.target.value && weekOf(e.target.value)) setWeek(weekOf(e.target.value)); }} /></label>
      <label>{t('Time zone')} <select className="input" value={zone} onChange={(e) => setZone(e.target.value)}>
        {zones.map((name) => <option key={name}>{name}</option>)}
      </select></label>
      <Button variant="primary" icon="clock" onClick={() => edit({})}>{t('Log work')}</Button>
      <Button icon="download" disabled={!rows.length || !!result.error} onClick={download}>CSV</Button>
    </div>
    <TimerBar clock={clock} onUse={(tracked) => edit({ tracked })} />
    {!approvals && <div className="time-actions">
      <span className="muted">{t('Approvals cover all work for one project and person in a UTC week.')}</span>
      <Button size="sm" onClick={() => { setZone('UTC'); if (scope === 'filter') setScope('mine'); }}>{t('Show approvals')}</Button>
    </div>}
    {result.error ? <ErrorNote message={result.error} /> : !result.data ? <p>{t('Loading…')}</p> : !rows.length ? <p>{t('No time logged this week')}</p> : <>
      <div className="table-wrap"><table className="table">
        <caption>{t('Minutes')} · {zone}</caption>
        <thead><tr>{header.map((cell) => <th key={cell}>{cell}</th>)}{approvals && <th>{t('Approval')}</th>}</tr></thead>
        <tbody>{rows.map((row, i) => {
          const group = groups[i];
          const state = period(group.projectId, group.user);
          const rights = project(group.projectId);
          const allowed = group.user && rights && !rights.archived && canEdit(rights)
            ? availableActions(state, group.user === user.id, rights.role === 'admin') : [];
          return <tr key={group.project + '/' + group.user}>
            {row.map((cell, j) => <td key={j}>{cell}</td>)}
            {approvals && <td><div className="time-actions">
              <strong>{state ? t(states[state]) : t('Draft')}</strong>
              {allowed.map((action) => <Button key={action} size="sm" disabled={busy}
                onClick={() => act(group.projectId, group.user, action)}>{t(actions[action])}</Button>)}
            </div></td>}
          </tr>;
        })}</tbody>
      </table></div>
      <h3>{t('Work log')}</h3>
      {entries.map(({ log, day }) => {
        const rights = project(log.projectId);
        const state = weekOf(logDay(log.startedAt, 'UTC')) === week ? period(log.projectId, log.userId) : undefined;
        const editable = rights && !rights.archived && canEdit(rights) && (!state || state === 'rejected');
        return <article className="time-entry" key={log.id}>
          <div>
            <time>{day}</time> · {person(log.userId)} · <Link href={'/issue/' + log.key}>{log.key}</Link> {log.summary}
            {log.note && <div className="muted">{log.note}</div>}
          </div>
          <div className="time-actions">
            <strong>{formatMinutes(log.minutes)}</strong>
            <span>{log.billableMinutes ? t('{duration} billable', { duration: formatMinutes(log.billableMinutes) }) : t('Non-billable')}</span>
            {state && <span>{t(states[state])}</span>}
            {editable && log.userId === user.id && <Button size="sm" onClick={() => edit({ entry: log })}>{t('Edit')}</Button>}
            {editable && (log.userId === user.id || rights.role === 'admin') && <AskButton size="sm" variant="ghost"
              question={{ title: t('Delete the logged time?'), body: t('{time} of {date} no longer counts as time spent on {key}.', { time: formatMinutes(log.minutes), date: day, key: log.key }), confirm: t('Delete') }}
              onConfirm={async () => { await api.del('/api/worklogs/' + log.id); await result.reload(); }}>{t('Delete')}</AskButton>}
          </div>
        </article>;
      })}
    </>}
    {editor && <EntryDialog {...editor} day={days.includes(today) ? today : week} zone={zone}
      onClose={() => edit(null)} onDone={() => void result.reload()} />}
  </section>;
}
