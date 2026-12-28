import { useEffect, useState, type FormEvent } from 'react';

import { api, onOrgFrozen } from '../api.ts';
import type { OrgDeletion } from '../bindings/OrgDeletion.ts';
import type { Organization } from '../bindings/Organization.ts';
import { formatDate, formatDateTime, t } from '../i18n/index.ts';
import { Link } from '../router.tsx';
import { useSession } from '../session.tsx';
import { Button, Dialog, Field, SettingsCard, nameShown, useBusy } from './ui.tsx';

/** The first organization of the instance, which is never deleted nor suspended. */
export const FIRST_ORG = 1;

/** Takes the request to delete the organization back, and loads the organization again. */
function useKeep(): [boolean, () => void] {
  const { refresh } = useSession();
  const [busy, run] = useBusy();

  return [
    busy,
    () =>
      void run(async () => {
        await api.del<Organization>('/api/org/deletion');
        await refresh();
      }, t('The organization stays')),
  ];
}

/**
 * Shown to everybody in an organization an owner asked to delete (TEAM-63): until the date its data
 * can only be read, while each person can still change their own account and leave it, and an
 * owner can keep it. And in one the instance's administrator suspended (TEAM-178), with the reason
 * and, for its owners, what they can still do, unless its deletion has been asked for. Both show when
 * both hold. A write refused because of either loads the organization again, so a tab opened before
 * it learns of it too.
 */
export function OrgFrozenNotice() {
  const { boot, user, refresh } = useSession();
  const [busy, keep] = useKeep();
  const deletion = boot.org?.deletion;
  const suspension = boot.org?.suspension;
  const owner = user.orgRole === 'owner';

  useEffect(() => {
    onOrgFrozen(() => void refresh().catch(() => undefined));

    return () => onOrgFrozen(null);
  }, [refresh]);

  return (
    <>
      {suspension && (
        <div className="org-changed org-suspension" role="status">
          <span>
            {t('The administrator of this instance suspended this organization on {date}. Its data can only be read; each person can still change their own account and leave the organization.', { date: formatDate(suspension.suspendedAt) })}
            <br />
            {t('Reason: {reason}', { reason: suspension.reason })}
            {owner && !deletion && (
              <>
                <br />
                <Link href="/settings/organization">{t('Download its data or delete it')}</Link>
              </>
            )}
          </span>
        </div>
      )}
      {deletion && (
        <div className="org-changed org-deletion" role="status">
          <span>{t('This organization will be deleted with everything in it after {date}. Until then its data can only be read; each person can still change their own account and leave the organization.', { date: formatDateTime(deletion.deleteAfter) })}</span>
          {owner && (
            <Button variant="primary" disabled={busy} onClick={keep}>
              {t('Keep the organization')}
            </Button>
          )}
        </div>
      )}
    </>
  );
}

/**
 * Deleting the organization, for its owners (TEAM-63): asked for by typing its name, then a week in
 * which its data can only be read and any owner can keep it. Not offered for the first organization of
 * the instance.
 */
export function DeleteOrganizationCard() {
  const { boot } = useSession();
  const [asking, setAsking] = useState(false);
  const org = boot.org;

  if (!org || org.id === FIRST_ORG) {
    return null;
  }

  if (org.deletion) {
    return <PendingDeletion deletion={org.deletion} />;
  }

  return (
    <SettingsCard
      title={t('Delete the organization')}
      lead={t('Deletes the organization with all its projects, issues, pages, files and settings. For a week its data can only be read and any owner can keep it; then it goes for good, and within 30 more days from the copies of the database the server makes by itself. Backup copies kept by the instance’s operator may last longer. Accounts stay, except those without a password that no other organization has: whoever belongs to no other organization can found or join one.')}
    >
      <Button variant="danger" onClick={() => setAsking(true)}>
        {t('Delete organization')}
      </Button>
      {asking && <DeleteOrganizationDialog name={org.name} onClose={() => setAsking(false)} />}
    </SettingsCard>
  );
}

function PendingDeletion({ deletion }: { deletion: OrgDeletion }) {
  const [busy, keep] = useKeep();

  return (
    <SettingsCard title={t('Delete the organization')}>
      <p>
        {t('{name} asked to delete the organization. Its data can only be read until {date}; then it is deleted for good, and within 30 more days from the copies of the database the server makes by itself. Backup copies kept by the instance’s operator may last longer.', {
          name: deletion.requestedBy ? nameShown(deletion.requestedBy) : '—',
          date: formatDateTime(deletion.deleteAfter),
        })}
      </p>
      <Button variant="primary" disabled={busy} onClick={keep}>
        {t('Keep the organization')}
      </Button>
    </SettingsCard>
  );
}

// The name has to be typed: a week later this cannot be taken back.
function DeleteOrganizationDialog({ name, onClose }: { name: string; onClose: () => void }) {
  const { refresh, moduleOnInstance } = useSession();
  const [typed, setTyped] = useState('');
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      await api.post<OrgDeletion>('/api/org/deletion', { confirm: typed.trim() });
      onClose();
      await refresh();
    });
  }

  return (
    <Dialog
      title={t('Delete {name}?', { name })}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="danger" type="submit" form="delete-organization" disabled={busy || typed.trim() !== name}>
            {t('Delete organization')}
          </Button>
        </>
      }
    >
      <form id="delete-organization" className="form" onSubmit={submit}>
        <p>
          {t('Every project, issue, page, test and agent run, file, setting and key of the organization goes, and its connections to GitHub and Atlassian are forgotten here. Nothing is deleted in GitHub, Jira or Confluence. For a week everybody can still read it, and any owner can keep it.')}
        </p>
        {moduleOnInstance('gitlab') && (
          <p>
            {t('The webhooks team-hub added to projects on GitLab are removed there. GitLab may refuse that; to learn which ones stay, remove the token in Settings → GitLab first.')}
          </p>
        )}
        <Field label={t('Type {key} to confirm', { key: name })}>
          <input className="input" autoFocus value={typed} onChange={(event) => setTyped(event.target.value)} />
        </Field>
      </form>
    </Dialog>
  );
}
