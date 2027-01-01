import { useState } from 'react';
import { localDay } from '../../calendar.ts';
import { Button } from '../../components/ui.tsx';
import { t } from '../../i18n/index.ts';
import { useSession } from '../../session.tsx';
import { csv, timesheet, weekOf, type Item } from './model.ts';

export function TimeSheet({ items }: { items: Item[] }) {
  const { userById } = useSession();
  const [week, setWeek] = useState(weekOf(localDay()));
  const [zone, setZone] = useState(() => Intl.DateTimeFormat().resolvedOptions().timeZone);
  const [zones] = useState(() => [...new Set([zone, 'UTC', ...(Intl.supportedValuesOf?.('timeZone') ?? [])])]);
  const { days, groups } = timesheet(items, week, zone);
  const header = [t('Person'), t('Project'), ...days, t('Total')];
  const rows = groups.map(({ user, project, minutes }) => [userById(user)?.name ?? '—', project, ...minutes, minutes.reduce((a, b) => a + b, 0)]);
  const download = () => {
    const link = document.createElement('a');
    link.download = 'timesheet-' + week + '.csv';
    link.href = URL.createObjectURL(new Blob([csv([header, ...rows])], { type: 'text/csv;charset=utf-8' }));
    link.click();
    URL.revokeObjectURL(link.href);
  };
  return <>
    <div className="inline-form">
      <label>{t('Week of')} <input className="input" type="date" value={week} onChange={(e) => { if (e.target.value) setWeek(weekOf(e.target.value)); }} /></label>
      <label>{t('Time zone')} <select className="input" value={zone} onChange={(e) => setZone(e.target.value)}>
        {zones.map((name) => <option key={name}>{name}</option>)}
      </select></label>
      <span>{t('Minutes')}</span>
      <Button icon="download" disabled={!rows.length} onClick={download}>CSV</Button>
    </div>
    <div className="table-wrap"><table className="table"><thead><tr>{header.map((cell) => <th key={cell}>{cell}</th>)}</tr></thead>
      <tbody>{rows.map((row, i) => <tr key={i}>{row.map((cell, j) => <td key={j}>{cell}</td>)}</tr>)}</tbody>
    </table></div>
    {!rows.length && <p>{t('No time logged this week')}</p>}
  </>;
}
