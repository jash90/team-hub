import { Fragment, useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { InstanceAccount } from '../bindings/InstanceAccount.ts';
import type { InstanceOrganization } from '../bindings/InstanceOrganization.ts';
import { AccountDeletionPlan, goingWith, isRefused } from '../components/delete-account.tsx';
import { FIRST_ORG } from '../components/org-deletion.tsx';
import { Button, Dialog, ErrorNote, Field, SettingsCard, SkeletonRows, Tag, useBusy } from '../components/ui.tsx';
import { countOf, formatDate, formatDateTime, formatSize, t } from '../i18n/index.ts';
import { translateServer } from '../i18n/server.ts';
import { legal } from '../legal.ts';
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
        {t('A founder can delete a suspended organization and, once it is gone, found another one while registration is open. Stopping abuse usually takes suspending their account too, under Accounts below.')}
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

/** That no mail goes to an address, the one about a suspension included. */
function MailStopped() {
  return (
    <>
      <br />
      <span className="muted">{t('No mail goes to this address: it bounced or was reported as spam. Tell this person about a suspension another way.')}</span>
    </>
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
            {owner.mailStopped && <MailStopped />}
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
        <Field label={t('Reason')} hint={t('Say what happened, which rule or law it breaks, and whether you know of it from a report, but not whose. Everybody in the organization reads it at the top of every page. Its owners see it in the audit log too, and are mailed it if this instance sends e-mail.')}>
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

/**
 * Suspending an account and restoring it (TEAM-181), under the organizations. An account is found by
 * its exact address, since nobody is shown a list of everybody, and whose it is shows only when it
 * owns an organization, as in the list above.
 */
export function InstanceAccountsCard() {
  const suspended = useRemote(() => api.get<InstanceAccount[]>('/api/admin/accounts/suspended'), []);
  const [email, setEmail] = useState('');
  // `null` when nobody has the address; nothing until it is looked for.
  const [found, setFound] = useState<InstanceAccount | null | undefined>(undefined);
  const [asked, setAsked] = useState<InstanceAccount | null>(null);
  const [deleting, setDeleting] = useState<InstanceAccount | null>(null);
  const [busy, run] = useBusy();

  function find(event: FormEvent): void {
    event.preventDefault();

    void run(async () => setFound(await api.post<InstanceAccount | null>('/api/admin/accounts/find', { email })));
  }

  function done(): void {
    setFound(undefined);
    void suspended.reload();
  }

  return (
    <SettingsCard
      title={t('Accounts')}
      lead={t('Nobody signs in to a suspended account: its sessions end, its API tokens, connected apps and runners stop, and what it asked for waits, until you restore it. What it did in its organizations stays.')}
    >
      <p className="muted settings-lead">{t('An account is found by its exact address. You see whose it is only when it owns an organization.')}</p>
      <form className="inline-form" onSubmit={find}>
        <input
          className="input"
          type="email"
          required
          aria-label={t('E-mail address')}
          placeholder={t('E-mail address')}
          value={email}
          onChange={(event) => {
            setEmail(event.target.value);
            setFound(undefined);
          }}
        />
        <Button type="submit" disabled={busy || email.trim() === ''}>
          {t('Find')}
        </Button>
      </form>
      <div role="status">
        {found === null && <p className="muted">{t('No account has this address.')}</p>}
        {found && <AccountsTable accounts={[found]} onAsk={setAsked} onDelete={setDeleting} />}
      </div>
      <h3 className="settings-subhead">{t('Suspended accounts')}</h3>
      {suspended.error && !suspended.data && <ErrorNote message={suspended.error} />}
      {!suspended.data && !suspended.error && <SkeletonRows rows={2} />}
      {suspended.data?.length === 0 && <p className="muted">{t('No account is suspended.')}</p>}
      {suspended.data && suspended.data.length > 0 && <AccountsTable accounts={suspended.data} onAsk={setAsked} onDelete={setDeleting} />}
      {asked && (asked.suspension ? <RestoreAccountDialog account={asked} onClose={() => setAsked(null)} onDone={done} /> : <SuspendAccountDialog account={asked} onClose={() => setAsked(null)} onDone={done} />)}
      {deleting && <DeleteForPersonDialog account={deleting} onClose={() => setDeleting(null)} onDone={done} />}
    </SettingsCard>
  );
}

function AccountsTable({ accounts, onAsk, onDelete }: { accounts: InstanceAccount[]; onAsk: (account: InstanceAccount) => void; onDelete: (account: InstanceAccount) => void }) {
  return (
    <table className="table table-plain people-table">
      <tbody>
        {accounts.map((account) => (
          <AccountRow key={account.id} account={account} onAsk={() => onAsk(account)} onDelete={() => onDelete(account)} />
        ))}
      </tbody>
    </table>
  );
}

/**
 * One account of the card, with the button that asks to suspend it, or to restore it, and to delete one
 * whose person cannot sign in to do it (TEAM-184).
 */
export function AccountRow({ account, onAsk, onDelete }: { account: InstanceAccount; onAsk: () => void; onDelete: () => void }) {
  const { suspension, owned } = account;

  return (
    <tr>
      <td>
        <strong>{account.email}</strong> {suspension && <Tag tone="red">{t('Account suspended since {date}', { date: formatDate(suspension.suspendedAt) })}</Tag>}
        <br />
        <span className="muted">
          {account.name && <>{account.name} · </>}
          {t('account since {date}', { date: formatDate(account.createdAt) })} · {countOf(account.organizations, 'organization', 'organizations')}
        </span>
        {account.mailStopped && <MailStopped />}
        {owned.length > 0 && (
          <>
            <br />
            <span className="muted">{t('Owns: {names}', { names: namesOf(owned) })}</span>
          </>
        )}
        {account.terms.map(({ version, acceptedAt }) => (
          <Fragment key={version}>
            <br />
            <span className="muted" title={formatDateTime(acceptedAt)}>
              {t('accepted the terms on {date}, version {version}', { date: formatDate(acceptedAt), version: version.slice(0, 12) })}{' '}
              <a href={`/api/admin/terms/${version}/en`} target="_blank" rel="noreferrer">
                English
              </a>{' '}
              <a href={`/api/admin/terms/${version}/pl`} target="_blank" rel="noreferrer">
                Polski
              </a>
            </span>
          </Fragment>
        ))}
        {account.terms.length === 0 && legal().terms && (
          <>
            <br />
            <span className="muted">{t('no record of accepting the terms')}</span>
          </>
        )}
        {suspension && (
          <>
            <br />
            <span className="muted">{t('Reason: {reason}', { reason: translateServer(suspension.reason) })}</span>
          </>
        )}
        {account.operator && (
          <>
            <br />
            <span className="muted">{t('It administers this instance, so it cannot be suspended. Take that role away under People first.')}</span>
          </>
        )}
      </td>
      <td className="cell-actions">
        {!account.operator && (
          <Button size="sm" variant={suspension ? 'default' : 'danger'} onClick={onAsk}>
            {suspension ? t('Restore') : t('Suspend')}
          </Button>
        )}
        {account.deletion && (
          <Button size="sm" variant="danger" onClick={onDelete}>
            {t('Delete')}
          </Button>
        )}
      </td>
    </tr>
  );
}

const namesOf = (owned: InstanceAccount['owned']): string => owned.map((organization) => organization.name).join(', ');

/** Whose account a dialog is about. */
function AccountName({ account }: { account: InstanceAccount }) {
  return (
    <strong>
      {account.email}
      {account.name && ` (${account.name})`}
    </strong>
  );
}

/** What suspending an account leaves behind: the organizations nobody else who can sign in owns. */
export function LeftWithoutOwner({ owned }: Pick<InstanceAccount, 'owned'>) {
  const left = owned.filter((organization) => organization.soleOwner);

  if (left.length === 0) {
    return null;
  }

  return (
    <p className="note">
      <span>{t('Organizations left without an owner who can sign in: {names}. Their members keep working, but nobody manages them until you restore the account.', { names: namesOf(left) })}</span>
    </p>
  );
}

function SuspendAccountDialog({ account, onClose, onDone }: { account: InstanceAccount; onClose: () => void; onDone: () => void }) {
  const [reason, setReason] = useState('');
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      await api.post('/api/admin/accounts/suspend', { email: account.email, reason: reason.trim() });
      onClose();
      onDone();
    }, t('Account suspended'));
  }

  return (
    <Dialog
      title={t('Suspend the account?')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="danger" type="submit" form="suspend-account" disabled={busy || reason.trim() === ''}>
            {t('Suspend')}
          </Button>
        </>
      }
    >
      <form id="suspend-account" className="form" onSubmit={submit}>
        <AccountName account={account} />
        <p>{t('The person is signed out everywhere at once and cannot sign in, and no link sets a password for them. Their API tokens, connected apps and runners stop, their queued runs and test jobs wait, and scheduled tasks that run as them fail. You can restore the account at any time.')}</p>
        {account.owned.length > 0 && <p>{t('If this owner switched on sending a project’s changes to Jira, the project stops exchanging changes with it until you restore the account or another owner switches it on again.')}</p>}
        <LeftWithoutOwner owned={account.owned} />
        <Field label={t('Reason')} hint={t('Say what happened, which rule or law it breaks, and whether you know of it from a report, but not whose. It is mailed to the person as you type it, if this instance sends e-mail. The person’s organizations see that the account is suspended, not why.')}>
          <textarea className="input" rows={4} required maxLength={LONGEST_REASON} autoFocus value={reason} onChange={(event) => setReason(event.target.value)} />
        </Field>
      </form>
    </Dialog>
  );
}

function RestoreAccountDialog({ account, onClose, onDone }: { account: InstanceAccount; onClose: () => void; onDone: () => void }) {
  const [busy, run] = useBusy();

  function restore(): void {
    void run(async () => {
      await api.post(`/api/admin/accounts/${account.id}/restore`);
      onClose();
      onDone();
    }, t('Account restored'));
  }

  return (
    <Dialog
      title={t('Restore the account?')}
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
        <AccountName account={account} />
        <p>{t('The person can sign in again with the password they had. Their API tokens, connected apps and runners work again, and what waited goes on by itself.')}</p>
        <p>{t('If somebody else got into the account, have the person set a new password right away with “Forgot your password?” on the sign-in page: that revokes the tokens and disconnects the apps. Changing the password in the profile does not.')}</p>
      </div>
    </Dialog>
  );
}

/**
 * Deletes the account of somebody who cannot sign in, when they have asked for it (TEAM-184): the
 * address has to be typed, as nobody takes this back.
 */
export function DeleteForPersonDialog({ account, onClose, onDone }: { account: InstanceAccount; onClose: () => void; onDone: () => void }) {
  const [typed, setTyped] = useState('');
  const [busy, run] = useBusy();
  const plan = account.deletion!;
  const refused = isRefused(plan);

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      await api.post('/api/admin/accounts/delete', { email: typed, organizations: goingWith(plan).map((organization) => organization.id) });
      onClose();
      onDone();
    }, t('Account deleted'));
  }

  return (
    <Dialog
      title={t('Delete the account?')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{refused ? t('Close') : t('Cancel')}</Button>
          {!refused && (
            <Button variant="danger" type="submit" form="delete-for-person" disabled={busy || typed.trim().toLowerCase() !== account.email.toLowerCase()}>
              {t('Delete account')}
            </Button>
          )}
        </>
      }
    >
      <form id="delete-for-person" className="form" onSubmit={submit}>
        <AccountName account={account} />
        <p>{t('Delete it only when its person has asked you to: they cannot sign in to do it themselves. It goes at once, and nobody can bring it back. What the person did in organizations that stay remains there, signed “Deleted account”.')}</p>
        {refused && <p>{t('This account cannot be deleted yet. Restore it, so that its person can settle this first:')}</p>}
        <AccountDeletionPlan plan={plan} />
        {account.suspension && !refused && (
          <p className="muted">{t('The account is suspended, so its address stays closed to new accounts here. Only a digest of it is kept.')}</p>
        )}
        {!refused && (
          <Field label={t('Type {key} to confirm', { key: account.email })}>
            <input className="input" autoComplete="off" value={typed} onChange={(event) => setTyped(event.target.value)} />
          </Field>
        )}
      </form>
    </Dialog>
  );
}
