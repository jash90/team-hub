import { useState } from 'react';
import { api } from '../../api.ts';
import { IssueKey } from '../../components/issue-bits.tsx';
import { Button, useBusy } from '../../components/ui.tsx';
import { formatDateTime, t } from '../../i18n/index.ts';
import { customers, elapsed, queueState, type Item, type Plan } from './model.ts';

type Props = { item: Item; editable: boolean; plan?: Plan; now: number; reload: () => Promise<unknown>; mode: string };

export function QueueRow({ item, editable, plan, now, reload, mode }: Props) {
  const [busy, run] = useBusy();
  const [target, setTarget] = useState('');
  const [until, setUntil] = useState('');
  const [customer, setCustomer] = useState('');
  const [source, setSource] = useState('');
  const paused = item.pauses.some(([, end]) => !end);
  const state = queueState(item, now);
  const action = (kind: string, values = {}) => void run(async () => {
    await api.post('/api/planning/issues/' + item.key, { kind, ...values });
    setTarget(''); setSource(''); setCustomer('');
    await reload();
  });
  const spent = plan?.responseMinutes ? elapsed(item.createdAt, item.response ? Date.parse(item.response) : now, plan, item.pauses) : null;
  return (
    <article className="planning-row">
      <div><IssueKey issue={item} /> {item.summary}</div>
      {mode === 'triage' && <>
        <span className="muted">{t(state)} {item.resume && state === 'snoozed' && formatDateTime(item.resume)}</span>
        {editable && <fieldset className="inline-form" disabled={busy}>
          <Button size="sm" onClick={() => action('accept')}>{t('Accept')}</Button>
          <Button size="sm" onClick={() => action('decline')}>{t('Decline')}</Button>
          {state !== 'open' && <Button size="sm" onClick={() => action('reopen')}>{t('Reopen')}</Button>}
          <input className="input" placeholder="WEB-123" aria-label={t('Duplicate of')} value={target} onChange={(e) => setTarget(e.target.value)} />
          <Button size="sm" disabled={!target.trim()} onClick={() => action('duplicate', { target: target.trim() })}>{t('Duplicate of')}</Button>
          <input className="input" type="datetime-local" aria-label={t('Snooze until')} value={until} onChange={(e) => setUntil(e.target.value)} />
          <Button size="sm" disabled={!(Date.parse(until) > now)} onClick={() => action('snooze', { until: new Date(until).toISOString() })}>{t('Snooze until')}</Button>
        </fieldset>}
      </>}
      {mode === 'customers' && <>
        <strong>{t('Customers')} · {customers(item.requests)}</strong>
        {item.requests.map((request) => <div key={request.id}>{request.customer} · {request.source} {editable && <Button size="sm" disabled={busy} onClick={() => action('removeRequest', { id: request.id })}>{t('Remove')}</Button>}</div>)}
        {editable && <fieldset className="inline-form" disabled={busy}>
          <input className="input" placeholder={t('Customer')} aria-label={t('Customer')} value={customer} onChange={(e) => setCustomer(e.target.value)} />
          <input className="input" placeholder={t('Source')} aria-label={t('Source')} value={source} onChange={(e) => setSource(e.target.value)} />
          <Button size="sm" disabled={!customer.trim() || !source.trim()} onClick={() => action('request', { customer, source })}>{t('Add')}</Button>
        </fieldset>}
      </>}
      {mode === 'sla' && (spent === null || !plan?.responseMinutes ? <span className="muted">{t('Set a response target in Portfolio')}</span> :
        <div className="inline-form">
          <strong className={spent > plan.responseMinutes ? 'danger' : ''}>{spent} / {plan.responseMinutes} min</strong>
          {spent > plan.responseMinutes && t('Overdue')}
          {item.response ? formatDateTime(item.response) : editable && <Button size="sm" disabled={busy} onClick={() => action(paused ? 'resume' : 'pause')}>{paused ? t('Resume') : t('Wait for customer')}</Button>}
        </div>)}
    </article>
  );
}
