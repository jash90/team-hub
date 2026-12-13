import { Fragment, useEffect, useState, type FormEvent, type ReactNode } from 'react';

import { api } from '../api.ts';
import type { InstanceStorage } from '../bindings/InstanceStorage.ts';
import type { OrgStorage } from '../bindings/OrgStorage.ts';
import { bytesToGb, changesQuota, gbToBytes, share } from '../bytes.ts';
import { Button, ErrorNote, ProgressBar, SettingsCard, SkeletonRows, Tag, useBusy } from '../components/ui.tsx';
import { formatDateTime, formatSize, t } from '../i18n/index.ts';
import { useModules, type StorageColumn } from '../modules.ts';
import { useRemote } from '../session.tsx';

/** "1.2 GB of 5 GB", with the bar that shows it. */
function Usage({ storage }: { storage: OrgStorage }) {
  const full = storage.usedBytes >= storage.quotaBytes;

  return (
    <span className="storage-usage">
      <ProgressBar done={Math.round(share(storage.usedBytes, storage.quotaBytes) * 1000)} total={1000} />
      <span className={full ? 'storage-full' : undefined}>{t('{used} of {quota}', { used: formatSize(storage.usedBytes), quota: formatSize(storage.quotaBytes) })}</span>
    </span>
  );
}

/**
 * What the organization's files take on the server against its quota (TEAM-63), for its owners.
 * Over the quota new uploads are refused; nothing is ever deleted to make room.
 */
export function OrgStorageCard() {
  const storage = useRemote(() => api.get<OrgStorage>('/api/org/storage'), []);
  const data = storage.data;

  return (
    <SettingsCard
      title={t('Storage')}
      lead={t('Attachments and the files of test runs count. Once the quota is used up, new files are refused; nothing is deleted to make room. Old test recordings go after 30 days. The instance’s operator can change the quota.')}
    >
      {storage.error && !data && <ErrorNote message={storage.error} />}
      {!data && !storage.error && <SkeletonRows rows={1} />}
      {data && (
        <div className="form">
          <Usage storage={data} />
          {data.usedBytes >= data.quotaBytes && <p className="storage-full">{t('The quota is used up: new files are refused until some are deleted or the quota is raised.')}</p>}
        </div>
      )}
    </SettingsCard>
  );
}

/**
 * The operator's Storage tab: every organization's storage, with the columns modules add to it,
 * and the cards of modules (the e2e module's storage nodes), inside the modules' providers.
 */
export function InstanceStorageTab() {
  const parts = useModules().flatMap((module) => (module.instanceStorage ? [module.instanceStorage] : []));
  const columns = parts.flatMap((part) => (part.column ? [part.column] : []));
  const content = (
    <>
      <InstanceStorageCard columns={columns} />
      {parts.map((part, index) => (
        <Fragment key={index}>{part.card()}</Fragment>
      ))}
    </>
  );

  return parts.reduceRight<ReactNode>((children, part) => <part.Provider>{children}</part.Provider>, content);
}

/** Every organization's storage and quota, and the instance's disk, for the instance's operator. */
export function InstanceStorageCard({ columns = [] }: { columns?: StorageColumn[] }) {
  const storage = useRemote(() => api.get<InstanceStorage>('/api/admin/orgs'), []);
  const data = storage.data;

  return (
    <SettingsCard
      title={t('Storage')}
      lead={t('What each organization’s files take, and its quota; an organization its owners asked to delete says when it goes. A lower quota deletes nothing: the organization’s uploads are refused until enough is gone. When the disk has less free than the room kept for the database, every upload is refused.')}
    >
      {storage.error && !data && <ErrorNote message={storage.error} />}
      {!data && !storage.error && <SkeletonRows rows={3} />}
      {data && (
        <>
          <p className="muted">
            {data.freeBytes === null
              ? t('Free on disk: unknown. Kept for the database: {reserve}. Default quota: {quota}.', { reserve: formatSize(data.diskReserveBytes), quota: formatSize(data.defaultQuotaBytes) })
              : t('Free on disk: {free}. Kept for the database: {reserve}. Default quota: {quota}.', {
                  free: formatSize(data.freeBytes),
                  reserve: formatSize(data.diskReserveBytes),
                  quota: formatSize(data.defaultQuotaBytes),
                })}
          </p>
          {data.freeBytes !== null && data.freeBytes < data.diskReserveBytes && <p className="storage-full">{t('The disk has less free than the room kept for the database: no uploads are taken.')}</p>}
          <table className="table table-plain storage-table">
            <thead>
              <tr>
                <th>{t('Organization')}</th>
                <th>{t('Used')}</th>
                <th>{t('Quota (GB)')}</th>
                {columns.map((column, index) => (
                  <th key={index}>{column.label()}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {data.organizations.map((organization) => (
                <QuotaRow key={organization.orgId} storage={organization} columns={columns} onSaved={() => void storage.reload()} />
              ))}
            </tbody>
          </table>
        </>
      )}
    </SettingsCard>
  );
}

function QuotaRow({ storage, columns, onSaved }: { storage: OrgStorage; columns: StorageColumn[]; onSaved: () => void }) {
  const [text, setText] = useState(bytesToGb(storage.quotaBytes));
  const [busy, run] = useBusy();
  const bytes = gbToBytes(text);

  useEffect(() => setText(bytesToGb(storage.quotaBytes)), [storage.quotaBytes]);

  function save(quotaBytes: number | null): void {
    void run(async () => {
      await api.put<OrgStorage>(`/api/admin/orgs/${storage.orgId}/quota`, { quotaBytes });
      onSaved();
    }, t('Saved'));
  }

  function submit(event: FormEvent): void {
    event.preventDefault();

    if (bytes !== null) {
      save(bytes);
    }
  }

  return (
    <tr>
      <td>
        {storage.name} {storage.customQuota ? <Tag tone="blue">{t('Own quota')}</Tag> : null}{' '}
        {storage.deleteAfter ? <Tag tone="red">{t('Deleted after {date}', { date: formatDateTime(storage.deleteAfter) })}</Tag> : null}
      </td>
      <td>
        <Usage storage={storage} />
      </td>
      <td>
        <form className="inline-form" onSubmit={submit}>
          <input className="input" inputMode="decimal" aria-label={t('Quota (GB)')} value={text} onChange={(event) => setText(event.target.value)} />
          <Button type="submit" disabled={busy || !changesQuota(storage, bytes)}>
            {t('Save')}
          </Button>
          {storage.customQuota && (
            <Button disabled={busy} onClick={() => save(null)}>
              {t('Default')}
            </Button>
          )}
        </form>
      </td>
      {columns.map((column, index) => (
        <td key={index}>
          <column.Cell orgId={storage.orgId} />
        </td>
      ))}
    </tr>
  );
}
