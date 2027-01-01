// The dialog that edits a sprint, or starts it with its dates.

import { useState, type FormEvent } from 'react';

import { api } from '../../api.ts';
import type { Sprint } from '../../bindings/Sprint.ts';
import { addDays, localDay } from '../../calendar.ts';
import { Button, Dialog, Field, toast, useBusy } from '../../components/ui.tsx';
import { t } from '../../i18n/index.ts';

export function SprintDialog({ sprint, start, onClose, onDone }: { sprint: Sprint; start: boolean; onClose: () => void; onDone: () => void }) {
  const [form, setForm] = useState(() => ({
    name: sprint.name,
    goal: sprint.goal,
    startDate: sprint.startDate ?? (start ? localDay() : ''),
    endDate: sprint.endDate,
  }));
  // Follow changes to the start only until someone chooses an end.
  const endDate = form.endDate ?? (start && form.startDate ? addDays(form.startDate, 14) : '');
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      await api.patch(`/api/sprints/${sprint.id}`, { ...form, endDate });

      if (start) {
        await api.post(`/api/sprints/${sprint.id}/start`, { startDate: form.startDate, endDate });
        toast(t('Sprint started'));
      }

      onDone();
      onClose();
    });
  }

  return (
    <Dialog
      title={start ? t('Start {name}', { name: sprint.name }) : t('Edit sprint')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="sprint-form" disabled={busy}>
            {start ? t('Start sprint') : t('Save')}
          </Button>
        </>
      }
    >
      <form id="sprint-form" className="form" onSubmit={submit}>
        <Field label={t('Name')}>
          <input className="input" required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} />
        </Field>
        <Field label={t('Sprint goal')}>
          <textarea className="input" rows={2} value={form.goal} onChange={(event) => setForm({ ...form, goal: event.target.value })} />
        </Field>
        <div className="form-row">
          <Field label={t('Starts')}>
            <input className="input" type="date" required={start} value={form.startDate} onChange={(event) => setForm({ ...form, startDate: event.target.value })} />
          </Field>
          <Field label={t('Ends')}>
            <input className="input" type="date" required={start} min={form.startDate || undefined} value={endDate} onChange={(event) => setForm({ ...form, endDate: event.target.value })} />
          </Field>
        </div>
      </form>
    </Dialog>
  );
}
