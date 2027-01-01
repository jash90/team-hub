import { useEffect, useState } from 'react';
import { api } from '../../api.ts';
import type { IssueRow } from '../../bindings/IssueRow.ts';
import type { Project } from '../../bindings/Project.ts';
import { IssueKey, canEdit, categoryLabel } from '../../components/issue-bits.tsx';
import { Button, ErrorNote, copyText } from '../../components/ui.tsx';
import { t } from '../../i18n/index.ts';
import { setParam, useSearchParams } from '../../router.tsx';
import { useRemote } from '../../session.tsx';
import { groupResults } from '../search/columns.ts';
import { queueState, type Data } from './model.ts';
import { Initiatives, Portfolio } from './portfolio.tsx';
import { QueueRow } from './queue.tsx';
import { TimeSheet } from './time.tsx';

export const views = { table: 'Table', board: 'Board', widgets: 'Dashboard', triage: 'Triage', portfolio: 'Portfolio', initiatives: 'Initiatives', time: 'Timesheet', customers: 'Customers', sla: 'SLA' };
type Props = { issues: IssueRow[]; projects: Map<number, Project>; mode: string };

export function Widgets({ issues, projects, query }: Omit<Props, 'mode'> & { query: string }) {
  const params = useSearchParams();
  const options = { count: t('Count'), chart: t('Status'), list: t('List') };
  const enabled = new Set((params.get('widgets') ?? 'count,chart,list').split(','));
  const columns = groupResults(issues, projects);
  const share = () => {
    const link = new URL(window.location.href);
    link.searchParams.set('q', query);
    void copyText(link.href);
  };
  return <>
    <div className="inline-form">
      {Object.entries(options).map(([id, title]) => <label key={id} className="check"><input type="checkbox" checked={enabled.has(id)}
        disabled={enabled.size === 1 && enabled.has(id)} onChange={(e) => {
          if (e.target.checked) enabled.add(id); else enabled.delete(id);
          setParam('widgets', [...enabled].join(','));
        }} /> {title}</label>)}
      <Button icon="copy" onClick={share}>{t('Copy link')}</Button>
    </div>
    <div className="filter-board">
      {enabled.has('count') && <section><h3>{t('Issues')}</h3><h1>{issues.length}</h1></section>}
      {enabled.has('chart') && <section><h3>{t('Status')}</h3>{(['todo', 'in_progress', 'done', 'unknown'] as const).map((key) =>
        <label className="planning-row" key={key}>{key === 'unknown' ? t('Unmapped status') : categoryLabel(key)} · {columns[key].length}
          <progress value={columns[key].length} max={issues.length} /></label>)}</section>}
      {enabled.has('list') && <section><h3>{t('List')}</h3>{issues.map((item) => <p key={item.key}><IssueKey issue={item} /> {item.summary}</p>)}</section>}
    </div>
  </>;
}

export function Planning({ issues, projects, mode }: Props) {
  const keys = issues.map((issue) => issue.key);
  const [now, setNow] = useState(Date.now);
  const [all, setAll] = useState(false);
  const result = useRemote(() => api.post<Data>('/api/planning/issues', keys), [keys.join(',')], (event) => event.kind === 'planning.updated', 30000);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 15000);
    return () => window.clearInterval(timer);
  }, []);
  if (result.error) return <ErrorNote message={result.error} />;
  if (!result.data) return <p>{t('Loading…')}</p>;
  const { rows, plans } = result.data;
  const byKey = new Map(rows.map((detail) => [detail.key, detail]));
  const items = issues.flatMap((issue) => {
    const detail = byKey.get(issue.key);
    return detail ? [{ ...issue, ...detail }] : [];
  });
  const selected = [...new Set(items.map((issue) => issue.projectId))].flatMap((id) => projects.get(id) ?? []);
  if (mode === 'time') return <TimeSheet items={items} />;
  if (mode === 'portfolio') return <Portfolio items={items} projects={selected} plans={plans} reload={result.reload} />;
  if (mode === 'initiatives') return <Initiatives projects={selected} />;
  const shown = items.filter((item) => mode !== 'triage' || all || queueState(item, now) === 'open');
  return <>
    {mode === 'triage' && <label className="check"><input type="checkbox" checked={all} onChange={(event) => setAll(event.target.checked)} />{t('Include reviewed and snoozed issues')}</label>}
    {mode === 'sla' && <p className="muted">{t('First response is the first comment by someone other than the reporter. Business hours use UTC.')}</p>}
    {!shown.length && <p>{t('No issues match')}</p>}
    {shown.map((item) => {
      const project = projects.get(item.projectId);
      return <QueueRow key={item.key} item={item} editable={!!project && !project.archived && canEdit(project)}
        plan={plans.find((p) => p.projectId === item.projectId)} now={now} reload={result.reload} mode={mode} />;
    })}
  </>;
}
