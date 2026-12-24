// Recordings of test jobs kept on this computer (TEAM-161). The app sends a lighter copy of each
// to the server as a job ends, unless that is off in the settings; the jobs whose recordings are
// still only here are listed in this card, each with a button that sends them, as
// `hub recordings upload <job>` does. The originals always stay in the app's data folder.
import { useState } from 'react';

import { Button } from '@web/components/ui.tsx';
import { countOf, t } from '@web/i18n/index.ts';
import { core, type LocalRecordings } from '../api.ts';
import { useRemote } from '../live.ts';

function megabytes(bytes: number): string {
  return (bytes / (1024 * 1024)).toFixed(1);
}

export function RecordingsCard() {
  const local = useRemote(() => core.localRecordings(), []);
  const [sending, setSending] = useState<number | 'all' | null>(null);
  const [said, setSaid] = useState<string[]>([]);
  const jobs = local.data ?? [];

  async function send(job: number | 'all'): Promise<void> {
    setSending(job);

    try {
      setSaid(await core.uploadRecordings(job === 'all' ? { all: true } : { job }));
    } catch (error) {
      setSaid([error instanceof Error ? error.message : String(error)]);
    } finally {
      setSending(null);
      local.reload();
    }
  }

  return (
    <section className="panel settings-card">
      <header className="panel-head">
        <h2>{t('Recordings')}</h2>
      </header>
      <p className="muted">
        {t('Recordings of test jobs stay in the app’s data folder. A lighter copy of each goes to the server too, so the run can be watched there; these jobs have recordings only on this computer.')}
      </p>
      {jobs.length === 0 ? (
        <p className="muted">{t('Every recording on this computer is on the server too.')}</p>
      ) : (
        <div>
          {jobs.map((job: LocalRecordings) => (
            <div key={job.jobId} className="list-row">
              <span>{t('Job {id}: {recordings}, {size} MB', { id: job.jobId, recordings: countOf(job.files.length, 'recording', 'recordings'), size: megabytes(job.bytes) })}</span>
              <Button size="sm" disabled={sending !== null} onClick={() => void send(job.jobId)}>
                {sending === job.jobId ? t('Sending…') : t('Send recordings to the server')}
              </Button>
            </div>
          ))}
        </div>
      )}
      {jobs.length > 1 && (
        <div className="list-row">
          <Button disabled={sending !== null} onClick={() => void send('all')}>
            {sending === 'all' ? t('Sending…') : t('Send all of them')}
          </Button>
        </div>
      )}
      {said.length > 0 && (
        <pre className="muted recordings-said" role="status">
          {said.join('\n')}
        </pre>
      )}
    </section>
  );
}
