import { useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { InstanceOrganization } from '../bindings/InstanceOrganization.ts';
import { FIRST_ORG } from '../components/org-deletion.tsx';
import { Button, Dialog, ErrorNote, Field, SettingsCard, SkeletonRows, Tag, useBusy } from '../components/ui.tsx';
import { countOf, formatDate, formatDateTime, formatSize, t } from '../i18n/index.ts';
import { useRemote } from '../session.tsx';

/** The longest reason the server takes (`services::suspension`). */
const LONGEST_REASON = 500;

/**
 * Every organization of the instance, for its administrator (TEAM-178): who owns it, so that there
 * is somebody to write to, and suspending it or restoring it. Its other people are a number, and
 * what is in it is not here. Quotas are on the Storage tab, what costs on the Limits tab.
 */
export function InstanceOrganizationsTab() {
  const remote = useRemote(() => api.get<InstanceOrganization[]>('/api/admin/organizations'), []);
  const [asked, setAsked] = useState<InstanceOrganization | null>(null);
  const organizations = remote.data;

  return (
    <SettingsCard
      title={t('Organizations')}
      lead={t('Every organization on this instance, with its owners. In a suspended organization data can only be read: its agents, tests, scheduled tasks, imports and syncs stop, and nobody joins it. Its owners can still download an archive of its data and delete it.')}
    >
      <p className="muted settings-lead">
        {t('A founder can delete a suspended organization and, once it is gone, found another one while registration is open. Stopping abuse usually takes suspending their account too, which this version does not do.')}
      </p>
      {remote.error && !organizations && <ErrorNote message={remote.error} />}
      {!organizations && !remote.error && <SkeletonRows rows={3} />}
      {organizations && (
        <table className="table table-plain people-table">
          <thead>
            <tr>
              <th>{t('Organization')}</th>
              <th>{t('Owners')}</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {organizations.map((organization) => (
              <OrganizationRow key={organization.id} organization={organization} onAsk={() => setAsked(organization)} />
            ))}
          </tbody>
        </table>
      )}
      {asked && (asked.suspension ? <RestoreDialog organization={asked} onClose={() => setAsked(null)} onDone={remote.reload} /> : <SuspendDialog organization={asked} onClose={() => setAsked(null)} onDone={remote.reload} />)}
    </SettingsCard>
  );
}

/** One organization of the tab, with the button that asks to suspend it, or to restore it. */
export function OrganizationRow({ organization, onAsk }: { organization: InstanceOrganization; onAsk: () => void }) {
  const { suspension, deleteAfter } = organization;

  return (
    <tr>
      <td>
        <strong>{organization.name}</strong> {suspension && <Tag tone="red">{t('Suspended since {date}', { date: formatDate(suspension.suspendedAt) })}</Tag>}{' '}
        {deleteAfter && <Tag tone="amber">{t('Deleted after {date}', { date: formatDateTime(deleteAfter) })}</Tag>}
        <br />
        <span className="muted">
          {t('founded {date}', { date: formatDate(organization.createdAt) })} · {countOf(organization.people, 'person', 'people')} · {formatSize(organization.usedBytes)}
        </span>
        {suspension && (
          <>
            <br />
            <span className="muted">{t('Reason: {reason}', { reason: suspension.reason })}</span>
          </>
        )}
      </td>
      <td>
        {organization.owners.map((owner) => (
          <div key={owner.id}>
            {owner.name} <a href={`mailto:${owner.email}`}>{owner.email}</a>
          </div>
        ))}
        {organization.owners.length === 0 && '—'}
      </td>
      <td className="cell-actions">
        {organization.id !== FIRST_ORG && (
          <Button size="sm" variant={suspension ? 'default' : 'danger'} onClick={onAsk}>
            {suspension ? t('Restore') : t('Suspend')}
          </Button>
        )}
      </td>
    </tr>
  );
}

function SuspendDialog({ organization, onClose, onDone }: { organization: InstanceOrganization; onClose: () => void; onDone: () => void }) {
  const [reason, setReason] = useState('');
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      await api.post(`/api/admin/organizations/${organization.id}/suspend`, { reason: reason.trim() });
      onClose();
      onDone();
    }, t('Organization suspended'));
  }

  return (
    <Dialog
      title={t('Suspend the organization?')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="danger" type="submit" form="suspend-organization" disabled={busy || reason.trim() === ''}>
            {t('Suspend')}
          </Button>
        </>
      }
    >
      <form id="suspend-organization" className="form" onSubmit={submit}>
        <strong>{organization.name}</strong>
        <p>{t('From now on its people can only read its data, and what runs for it stops, an import from Jira under way too. Each person can still change their own account and leave. You can restore it at any time.')}</p>
        <Field label={t('Reason')} hint={t('Everybody in the organization reads it at the top of every page, and its owners in the audit log too.')}>
          <textarea className="input" rows={4} required maxLength={LONGEST_REASON} autoFocus value={reason} onChange={(event) => setReason(event.target.value)} />
        </Field>
      </form>
    </Dialog>
  );
}

/** What restoring an organization changes: nothing yet for its people where it is to be deleted, which freezes it as well. */
export function WhatRestoringDoes({ deleteAfter }: Pick<InstanceOrganization, 'deleteAfter'>) {
  return (
    <p>
      {deleteAfter
        ? t('The suspension ends, but an owner asked to delete the organization: its data can still only be read, and after {date} it is deleted, unless one of its owners keeps it.', { date: formatDateTime(deleteAfter) })
        : t('Its people change its data again, and its scheduled tasks, syncs and queued runs go on by themselves. An import from Jira that the suspension stopped does not: an owner starts it again.')}
    </p>
  );
}

function RestoreDialog({ organization, onClose, onDone }: { organization: InstanceOrganization; onClose: () => void; onDone: () => void }) {
  const [busy, run] = useBusy();

  function restore(): void {
    void run(async () => {
      await api.post(`/api/admin/organizations/${organization.id}/restore`);
      onClose();
      onDone();
    }, t('Organization restored'));
  }

  return (
    <Dialog
      title={t('Restore the organization?')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" disabled={busy} onClick={restore}>
            {t('Restore')}
          </Button>
        </>
      }
    >
      <div className="form">
        <strong>{organization.name}</strong>
        <WhatRestoringDoes deleteAfter={organization.deleteAfter} />
      </div>
    </Dialog>
  );
}
