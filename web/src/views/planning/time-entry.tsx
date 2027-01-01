import { useState } from 'react';
import { api } from '../../api.ts';
import type { QuickHit } from '../../bindings/QuickHit.ts';
import { localDay } from '../../calendar.ts';
import { Button, Dialog, Field, useBusy } from '../../components/ui.tsx';
import { formatMinutes, t } from '../../i18n/index.ts';
import { useRemote } from '../../session.tsx';
import type { Timer } from './time-clock.ts';
import { TimerBar, useTimer } from './time-timer.tsx';
import { logDay, type TimeEntry } from './time-model.ts';
import './time.css';

type Props = {
  onClose: () => void;
  onDone: () => void;
  issue?: { key: string; estimateMinutes: number | null };
  entry?: TimeEntry;
  day?: string;
  zone?: string;
  tracked?: Timer;
};

export function EntryDialog({ onClose, onDone, issue, entry, day, zone, tracked }: Props) {
  const [target, setTarget] = useState(issue?.key ?? entry?.key ?? tracked?.key ?? '');
  const key = target.trim().toUpperCase();
  const hits = useRemote(() => !issue && !entry && key.length > 1
    ? api.get<QuickHit[]>('/api/quick?q=' + encodeURIComponent(key)) : Promise.resolve([]), [key]);
  const clock = useTimer();
  const [used, setUsed] = useState(tracked);
  const started = entry?.startedAt ?? used?.startedAt;
  const [date, setDate] = useState(started ? logDay(started, zone) : day ?? localDay());
  const [spent, setSpent] = useState(entry ? entry.minutes + 'm' : tracked ? Math.max(1, Math.round(tracked.elapsed / 60000)) + 'm' : '');
  const [note, setNote] = useState(entry?.note ?? '');
  const [billing, setBilling] = useState(!entry?.billableMinutes ? 'none' : entry.billableMinutes === entry.minutes ? 'all' : 'part');
  const [part, setPart] = useState(String(entry?.billableMinutes ?? ''));
  const [estimate, setEstimate] = useState('');
  const [busy, run] = useBusy();
  const invalidEstimate = !!estimate.trim() && !(Number(estimate.replace(',', '.')) >= 0 && Number.isFinite(Number(estimate.replace(',', '.'))));
  const invalidWork = !key || !date || (billing === 'part' && (!Number.isInteger(Number(part)) || Number(part) <= 0));
  const save = () => void run(async () => {
    if (spent.trim()) {
      const now = new Date().toISOString();
      const startedAt = started && logDay(started, zone) === date ? started : logDay(now, zone) === date ? now : date;
      const body = { spent, startedAt, note, ...(billing === 'all' ? { billable: true } : { billableMinutes: billing === 'part' ? Number(part) : 0 }) };
      if (entry) await api.put('/api/worklogs/' + entry.id, body);
      else await api.post('/api/issues/' + encodeURIComponent(key) + '/worklogs', body);
      if (used && used.startedAt === clock.timer?.startedAt && used.elapsed === clock.timer.elapsed && clock.timer.runningSince === null) clock.change(null);
      // A refused estimate must never post an already accepted worklog a second time.
      setSpent('');
      setUsed(undefined);
      onDone();
    }
    if (issue && estimate.trim()) {
      await api.patch('/api/issues/' + issue.key, { estimateMinutes: Math.round(Number(estimate.replace(',', '.')) * 60) });
      onDone();
    }
    onClose();
  });
  const title = issue ? t('Log work on {key}', { key }) : entry ? t('Edit logged time') : t('Log work');
  return <Dialog title={title} onClose={onClose} footer={<>
    <Button onClick={onClose}>{t('Cancel')}</Button>
    <Button variant="primary" disabled={busy || invalidEstimate || (spent.trim() ? invalidWork : !estimate.trim())} onClick={save}>{t('Save')}</Button>
  </>}>
    <div className="form">
      {entry && <strong>{entry.key} · {entry.summary}</strong>}
      {!issue && !entry && <>
        <Field label={t('Issue')} hint={t('A key such as WEB-12, or words from the summary')}>
          <input className="input" value={target} disabled={!!used} onChange={(e) => setTarget(e.target.value)} />
        </Field>
        {!used && hits.data?.filter((hit) => hit.kind === 'issue' && hit.id !== key).slice(0, 5).map((hit) =>
          <Button key={hit.id} variant="ghost" onClick={() => setTarget(hit.id)}>{hit.id} · {hit.title}</Button>)}
      </>}
      <Field label={t('Time spent')} hint={t('For example 1h 30m, 45m or 2d (a day is 8 hours)')}>
        <input aria-label={t('Time spent')} className="input" value={spent} onChange={(e) => setSpent(e.target.value)} placeholder="1h 30m" />
      </Field>
      {!entry && <TimerBar clock={clock} issueKey={key} onUse={(timer) => {
        setTarget(timer.key);
        setUsed(timer);
        setDate(logDay(timer.startedAt, zone));
        setSpent(Math.max(1, Math.round(timer.elapsed / 60000)) + 'm');
      }} />}
      <Field label={t('Work date')}><input className="input" type="date" value={date} onChange={(e) => setDate(e.target.value)} /></Field>
      <Field label={t('What was done')}>
        <input className="input" value={note} onChange={(event) => setNote(event.target.value)} />
      </Field>
      <Field label={t('Billing')}><select className="input" value={billing} onChange={(e) => setBilling(e.target.value)}>
        <option value="none">{t('Non-billable')}</option>
        <option value="all">{t('Billable')}</option>
        <option value="part">{t('Partially billable')}</option>
      </select></Field>
      {billing === 'part' && <Field label={t('Billable minutes')}><input className="input" type="number" min="1" value={part} onChange={(e) => setPart(e.target.value)} /></Field>}
      {issue && <Field label={t('Original estimate (hours)')} hint={issue.estimateMinutes !== null ? t('Currently {estimate}', { estimate: formatMinutes(issue.estimateMinutes) }) : undefined}>
        <input className="input" inputMode="decimal" value={estimate} aria-invalid={invalidEstimate} onChange={(e) => setEstimate(e.target.value)} />
      </Field>}
    </div>
  </Dialog>;
}
