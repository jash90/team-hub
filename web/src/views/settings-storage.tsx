import { Fragment, useEffect, useState, type FormEvent, type ReactNode } from 'react';

import { api } from '../api.ts';
import type { DatabaseCopies } from '../bindings/DatabaseCopies.ts';
import type { E2eProjectStorage } from '../bindings/E2eProjectStorage.ts';
import type { E2eProjectsStorage } from '../bindings/E2eProjectsStorage.ts';
import type { E2eStorageDefaults } from '../bindings/E2eStorageDefaults.ts';
import type { InstanceStorage } from '../bindings/InstanceStorage.ts';
import type { OrgStorage } from '../bindings/OrgStorage.ts';
import { bytesToMb, changesQuota, gbToBytes, mbToBytes, optionalBytes, share } from '../bytes.ts';
import { ContactLink } from '../components/legal.tsx';
import { Button, ErrorNote, ProgressBar, SettingsCard, SkeletonRows, TableScroll, Tag, useBusy } from '../components/ui.tsx';
import { formatDateTime, formatGb, formatSize, t, timeAgo } from '../i18n/index.ts';
import { legal } from '../legal.ts';
import { useInstanceModules, type StorageColumn } from '../modules.ts';
import { Link } from '../router.tsx';
import { useRemote, useSession } from '../session.tsx';

/** "1.2 GB of 5 GB", with the bar that shows it; the quota with the decimals it was set with. */
export function Usage({ storage }: { storage: { usedBytes: number; quotaBytes: number } }) {
  const full = storage.usedBytes >= storage.quotaBytes;

  return (
    <span className="storage-usage">
      <ProgressBar done={Math.round(share(storage.usedBytes, storage.quotaBytes) * 1000)} total={1000} />
      <span className={full ? 'storage-full' : undefined}>{t('{used} of {quota}', { used: formatSize(storage.usedBytes), quota: formatSize(storage.quotaBytes, 2) })}</span>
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
  const projects = useSession().moduleEnabled('e2e');
  const { contact } = legal();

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
          {contact && (
            <p className="storage-contact muted">
              {t('Need more room? Write to')} <ContactLink contact={contact}>{contact}</ContactLink>
            </p>
          )}
        </div>
      )}
      {projects && <OwnProjectsStorage />}
    </SettingsCard>
  );
}

/** What a project's files take: against its own quota when it has one, otherwise the size alone. */
function ProjectUsage({ project }: { project: E2eProjectStorage }) {
  return project.quotaBytes === null ? <span>{formatSize(project.usedBytes)}</span> : <Usage storage={{ usedBytes: project.usedBytes, quotaBytes: project.quotaBytes }} />;
}

/**
 * The projects of the owners' organization with what their test run files and test files take, and
 * the limits the instance's operator set for them (read-only: only the operator changes them).
 */
function OwnProjectsStorage() {
  const storage = useRemote(() => api.get<E2eProjectsStorage>('/api/m/e2e/org/storage'), []);
  const data = storage.data;

  return (
    <div className="form">
      <h3>{t('Projects')}</h3>
      <p className="muted">{t('What each project’s test run files and test files take. A project without a quota of its own is limited by the organization’s quota alone.')}</p>
      {storage.error && !data && <ErrorNote message={storage.error} />}
      {!data && !storage.error && <SkeletonRows rows={2} />}
      {data && (
        <TableScroll label={t('Projects')}>
          <table className="table table-plain storage-table settings-rows">
            <thead>
              <tr>
                <th>{t('Project')}</th>
                <th>{t('Used')}</th>
                <th>{t('Quota')}</th>
                <th>{t('Limit per file')}</th>
                <th>{t('Limit per run')}</th>
              </tr>
            </thead>
            <tbody>
              {data.projects.map((project) => (
                <tr key={project.key}>
                  <td>
                    {project.key} <span className="muted">{project.name}</span>
                  </td>
                  <td data-label={project.quotaBytes === null ? t('Used') : undefined}>
                    <ProjectUsage project={project} />
                  </td>
                  <td data-label={t('Quota')}>{project.quotaBytes === null ? t('The organization’s') : formatSize(project.quotaBytes, 2)}</td>
                  <td data-label={t('Limit per file')}>{formatSize(project.maxFileBytes ?? data.defaults.maxFileBytes)}</td>
                  <td data-label={t('Limit per run')}>{formatSize(project.maxRunBytes ?? data.defaults.maxRunBytes)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </TableScroll>
      )}
    </div>
  );
}

/**
 * The operator's Storage tab: every organization's storage, with the columns modules add to it,
 * and the cards of modules (the e2e module's storage nodes), inside the modules' providers.
 */
export function InstanceStorageTab() {
  // Even a module switched off for the operator's own organization: these are the instance's.
  const parts = useInstanceModules().flatMap((module) => (module.instanceStorage ? [module.instanceStorage] : []));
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

/** A daily copy of the database should never be older than this. */
const LATE_MS = 48 * 3600 * 1000;

/**
 * The copies of the database the server has beside it (TEAM-180), for the instance's operator: the
 * newest and how many there are, and whether the daily ones are switched off, missing or late.
 */
export function DatabaseCopiesNote({ copies }: { copies: DatabaseCopies }) {
  const { newest } = copies;
  const on = copies.daily > 0;

  return (
    <div className="storage-copies">
      {newest && (
        <p className="muted">
          {t('Newest copy of the database: {date} ({ago}), {size}. Copies kept: {count}.', {
            date: formatDateTime(newest.madeAt),
            ago: timeAgo(newest.madeAt),
            size: formatSize(newest.bytes),
            count: copies.count,
          })}{' '}
          {t('The copies are on the server’s own disk, so they do not replace one kept elsewhere.')}
        </p>
      )}
      {!on && <p className="muted">{t('Daily copies of the database are off (TEAM_HUB_BACKUPS=0): make sure something else makes them, such as your hosting.')}</p>}
      {on && !newest && (
        <p className="storage-full">{t('There is no copy of the database yet. The server makes the first a minute or so after it starts; if there is none by then, its log says why.')}</p>
      )}
      {on && newest && Date.now() - Date.parse(newest.madeAt) > LATE_MS && (
        <p className="storage-full">{t('No copy of the database for more than 48 hours, though the server should make one every day. Most often the disk has too little room; the server’s log says why.')}</p>
      )}
    </div>
  );
}

/** Every organization's storage and quota, and the instance's disk, for the instance's operator. */
export function InstanceStorageCard({ columns = [] }: { columns?: StorageColumn[] }) {
  const storage = useRemote(() => api.get<InstanceStorage>('/api/admin/orgs'), []);
  const data = storage.data;
  const projects = useSession().moduleOnInstance('e2e');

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
              ? t('Free on disk: unknown. Kept for the database: {reserve}. Default quota: {quota}.', { reserve: formatSize(data.diskReserveBytes), quota: formatSize(data.defaultQuotaBytes, 2) })
              : t('Free on disk: {free}. Kept for the database: {reserve}. Default quota: {quota}.', {
                  free: formatSize(data.freeBytes),
                  reserve: formatSize(data.diskReserveBytes),
                  quota: formatSize(data.defaultQuotaBytes, 2),
                })}{' '}
            <Link href="/settings/limits">{t('Change the default quota in Settings → Limits')}</Link>
          </p>
          {!data.takesFiles && <p className="storage-full">{t('The disk has less free than the room kept for the database: no uploads are taken.')}</p>}
          <DatabaseCopiesNote copies={data.copies} />
          {projects && <StorageDefaultsForm />}
          <table className="table table-plain storage-table settings-rows">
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
                <QuotaRow key={organization.orgId} storage={organization} projects={projects} columns={columns} onSaved={() => void storage.reload()} />
              ))}
            </tbody>
          </table>
        </>
      )}
    </SettingsCard>
  );
}

function QuotaRow({ storage, projects, columns, onSaved }: { storage: OrgStorage; projects: boolean; columns: StorageColumn[]; onSaved: () => void }) {
  const [text, setText] = useState(formatGb(storage.quotaBytes));
  const [open, setOpen] = useState(false);
  const [busy, run] = useBusy();
  const bytes = gbToBytes(text);

  useEffect(() => setText(formatGb(storage.quotaBytes)), [storage.quotaBytes]);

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
    <>
      <tr>
        <td>
          {projects ? (
            <button type="button" className="link-button" aria-expanded={open} onClick={() => setOpen(!open)}>
              {open ? '▾' : '▸'} <span className="visually-hidden">{t('Projects')}</span> <span className="storage-name">{storage.name}</span>
            </button>
          ) : (
            storage.name
          )}{' '}
          {storage.customQuota ? <Tag tone="blue">{t('Own quota')}</Tag> : null}{' '}
          {storage.deleteAfter ? <Tag tone="red">{t('Deleted after {date}', { date: formatDateTime(storage.deleteAfter) })}</Tag> : null}
        </td>
        <td>
          <Usage storage={storage} />
        </td>
        <td data-label={t('Quota (GB)')}>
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
          <td key={index} data-label={column.label()}>
            <column.Cell orgId={storage.orgId} />
          </td>
        ))}
      </tr>
      {open && (
        <tr>
          <td colSpan={3 + columns.length}>
            <OrgProjectsStorage orgId={storage.orgId} />
          </td>
        </tr>
      )}
    </>
  );
}

/**
 * What one file of a test run, and one run, may take wherever a project sets nothing of its own,
 * for the instance's operator. Lowering them deletes nothing.
 */
function StorageDefaultsForm() {
  const defaults = useRemote(() => api.get<E2eStorageDefaults>('/api/m/e2e/admin/limits'), []);
  const [file, setFile] = useState('');
  const [perRun, setPerRun] = useState('');
  const [busy, run] = useBusy();
  const data = defaults.data;
  const fileBytes = mbToBytes(file);
  const runBytes = mbToBytes(perRun);

  useEffect(() => {
    if (data) {
      setFile(bytesToMb(data.maxFileBytes));
      setPerRun(bytesToMb(data.maxRunBytes));
    }
  }, [data]);

  function submit(event: FormEvent): void {
    event.preventDefault();

    if (fileBytes !== null && runBytes !== null) {
      void run(async () => {
        await api.put<E2eStorageDefaults>('/api/m/e2e/admin/limits', { maxFileBytes: fileBytes, maxRunBytes: runBytes });
        void defaults.reload();
      }, t('Saved'));
    }
  }

  if (defaults.error && !data) {
    return <ErrorNote message={defaults.error} />;
  }

  if (!data) {
    return <SkeletonRows rows={1} />;
  }

  const changed = fileBytes !== data.maxFileBytes || runBytes !== data.maxRunBytes;

  return (
    <form className="inline-form storage-table" onSubmit={submit}>
      <span>{t('Test run files, unless a project has its own limits:')}</span>
      <label className="inline-field">
        {t('Limit per file (MB)')}
        <input className="input" inputMode="decimal" value={file} onChange={(event) => setFile(event.target.value)} />
      </label>
      <label className="inline-field">
        {t('Limit per run (MB)')}
        <input className="input" inputMode="decimal" value={perRun} onChange={(event) => setPerRun(event.target.value)} />
      </label>
      <Button type="submit" disabled={busy || fileBytes === null || runBytes === null || !changed}>
        {t('Save')}
      </Button>
    </form>
  );
}

/**
 * The projects of one organization with what their files take and their limits, which the operator
 * sets here: an empty field is none of the project's own (the organization's quota alone, the
 * instance's defaults per file and per run). Nothing else of a project is shown.
 */
function OrgProjectsStorage({ orgId }: { orgId: number }) {
  const storage = useRemote(() => api.get<E2eProjectsStorage>(`/api/m/e2e/admin/orgs/${orgId}/projects`), [orgId]);
  const data = storage.data;

  if (storage.error && !data) {
    return <ErrorNote message={storage.error} />;
  }

  if (!data) {
    return <SkeletonRows rows={2} />;
  }

  if (data.projects.length === 0) {
    return <p className="muted">{t('No projects yet')}</p>;
  }

  return (
    <table className="table table-plain storage-table settings-rows">
      <thead>
        <tr>
          <th>{t('Project')}</th>
          <th>{t('Used')}</th>
          <th>{t('Limits')}</th>
        </tr>
      </thead>
      <tbody>
        {data.projects.map((project) => (
          <ProjectLimitsRow key={project.key} orgId={orgId} project={project} defaults={data.defaults} onSaved={() => void storage.reload()} />
        ))}
      </tbody>
    </table>
  );
}

function ProjectLimitsRow({ orgId, project, defaults, onSaved }: { orgId: number; project: E2eProjectStorage; defaults: E2eStorageDefaults; onSaved: () => void }) {
  const shown = (bytes: number | null, toText: (bytes: number) => string) => (bytes === null ? '' : toText(bytes));
  const [quota, setQuota] = useState(shown(project.quotaBytes, formatGb));
  const [file, setFile] = useState(shown(project.maxFileBytes, bytesToMb));
  const [perRun, setPerRun] = useState(shown(project.maxRunBytes, bytesToMb));
  const [busy, run] = useBusy();
  const wanted = { quotaBytes: optionalBytes(quota, gbToBytes), maxFileBytes: optionalBytes(file, mbToBytes), maxRunBytes: optionalBytes(perRun, mbToBytes) };
  const valid = wanted.quotaBytes !== undefined && wanted.maxFileBytes !== undefined && wanted.maxRunBytes !== undefined;
  const changed = wanted.quotaBytes !== project.quotaBytes || wanted.maxFileBytes !== project.maxFileBytes || wanted.maxRunBytes !== project.maxRunBytes;

  useEffect(() => {
    setQuota(shown(project.quotaBytes, formatGb));
    setFile(shown(project.maxFileBytes, bytesToMb));
    setPerRun(shown(project.maxRunBytes, bytesToMb));
  }, [project.quotaBytes, project.maxFileBytes, project.maxRunBytes]);

  function submit(event: FormEvent): void {
    event.preventDefault();

    if (valid) {
      void run(async () => {
        await api.put<E2eProjectStorage>(`/api/m/e2e/admin/orgs/${orgId}/projects/${encodeURIComponent(project.key)}/limits`, wanted);
        onSaved();
      }, t('Saved'));
    }
  }

  return (
    <tr>
      <td>
        {project.key} <span className="muted">{project.name}</span>
      </td>
      <td data-label={project.quotaBytes === null ? t('Used') : undefined}>
        <ProjectUsage project={project} />
      </td>
      <td>
        <form className="inline-form" onSubmit={submit}>
          <label className="inline-field">
            <span className="field-name">{t('Quota (GB)')}</span>
            <input className="input" inputMode="decimal" aria-label={t('Quota (GB)')} title={t('Quota (GB)')} placeholder={t('The organization’s')} value={quota} onChange={(event) => setQuota(event.target.value)} />
          </label>
          <label className="inline-field">
            <span className="field-name">{t('Limit per file (MB)')}</span>
            <input
              className="input"
              inputMode="decimal"
              aria-label={t('Limit per file (MB)')}
              title={t('Limit per file (MB)')}
              placeholder={bytesToMb(defaults.maxFileBytes)}
              value={file}
              onChange={(event) => setFile(event.target.value)}
            />
          </label>
          <label className="inline-field">
            <span className="field-name">{t('Limit per run (MB)')}</span>
            <input
              className="input"
              inputMode="decimal"
              aria-label={t('Limit per run (MB)')}
              title={t('Limit per run (MB)')}
              placeholder={bytesToMb(defaults.maxRunBytes)}
              value={perRun}
              onChange={(event) => setPerRun(event.target.value)}
            />
          </label>
          <Button type="submit" disabled={busy || !valid || !changed}>
            {t('Save')}
          </Button>
        </form>
      </td>
    </tr>
  );
}
