import { useEffect } from 'react';

import { api } from '../api.ts';
import type { OrgExport } from '../bindings/OrgExport.ts';
import { Button, ErrorNote, SettingsCard, SkeletonRows, Spinner, useBusy } from '../components/ui.tsx';
import { formatDateTime, formatSize, t } from '../i18n/index.ts';
import { useRemote, useSession } from '../session.tsx';

/** How often the card asks again while an archive is being made, should a live update be missed. */
const POLL_MS = 5000;

/**
 * The archive of the organization's data and files (TEAM-63), for its owners: they ask for one,
 * it is made in the background, and they download it for seven days. Only the newest ready one is
 * kept; it stays downloadable while a newer one is being made or after that one failed. While the
 * organization is to be deleted no new one is made, and the last one stays downloadable.
 */
export function OrgExportCard() {
  const frozen = Boolean(useSession().boot.org?.deletion);
  const remote = useRemote(() => api.get<OrgExport | null>('/api/org/export'), [], (event) => event.kind === 'org.export');
  const [busy, run] = useBusy();
  const exported = remote.data;
  const running = exported?.state === 'running';
  const { reload, set } = remote;

  useEffect(() => {
    if (!running) {
      return undefined;
    }

    const timer = window.setInterval(() => void reload(), POLL_MS);

    return () => window.clearInterval(timer);
  }, [running, reload]);

  function start(): void {
    void run(async () => {
      set(await api.post<OrgExport>('/api/org/export'));
    });
  }

  return (
    <SettingsCard
      title={t('Export')}
      lead={t('An archive of everything the organization keeps: its projects, issues, pages and settings as JSON, with the files attached to issues. Files of test runs are not in it. It is made in the background and can be downloaded for 7 days.')}
    >
      {remote.error && exported === undefined && <ErrorNote message={remote.error} />}
      {exported === undefined && !remote.error && <SkeletonRows rows={1} />}
      {exported !== undefined && (
        <div className="form">
          {exported && <ExportStatus exported={exported} />}
          {exported?.earlier && <ExportLink exported={exported.earlier} />}
          {frozen && <p className="muted">{t('While the organization is to be deleted no new archive is made; the last one can be downloaded until the deletion starts.')}</p>}
          <div>
            <Button variant={exported?.downloadUrl ? 'default' : 'primary'} onClick={start} disabled={busy || running || frozen}>
              {exported ? t('Make a new archive') : t('Make an archive')}
            </Button>
          </div>
        </div>
      )}
    </SettingsCard>
  );
}

function ExportStatus({ exported }: { exported: OrgExport }) {
  if (exported.state === 'running') {
    return <Spinner label={t('The archive is being made. This page shows the link once it is ready.')} />;
  }

  if (exported.state === 'failed') {
    return <p className="storage-full">{t('The archive could not be made. Try again; if it fails again, ask the instance’s operator.')}</p>;
  }

  if (!exported.downloadUrl) {
    return <p className="muted">{t('The last archive has expired.')}</p>;
  }

  return <ExportLink exported={exported} />;
}

/** The link to a ready archive, with its size and until when it can be downloaded. */
function ExportLink({ exported }: { exported: OrgExport }) {
  return (
    <p>
      <a className="button button-primary button-md" href={exported.downloadUrl ?? undefined} download>
        {t('Download the archive')}
      </a>{' '}
      <span className="muted">
        {t('{size}, made {made}; the link works until {until}.', {
          size: formatSize(exported.sizeBytes ?? 0),
          made: formatDateTime(exported.finishedAt),
          until: formatDateTime(exported.expiresAt),
        })}
      </span>
    </p>
  );
}
