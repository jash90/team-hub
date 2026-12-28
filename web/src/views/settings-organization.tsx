import { useEffect, useRef, useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { Organization } from '../bindings/Organization.ts';
import { DeleteOrganizationCard } from '../components/org-deletion.tsx';
import { Avatar, Button, Field, SettingsCard, Tag, useBusy } from '../components/ui.tsx';
import { t } from '../i18n/index.ts';
import { useSession } from '../session.tsx';
import { JoinCodeCard, JoinRequestsCard } from './settings-joining.tsx';
import { People } from './settings-people.tsx';
import { OrgExportCard } from './settings-export.tsx';
import { OrgStorageCard } from './settings-storage.tsx';

/**
 * The organization the session acts in (TEAM-62): its name, which its owners change, and its
 * people with their roles. Owners also manage the people, the requests to join and the join code
 * here, see what the organization's files take against its storage quota, download an archive
 * of its data and may ask to delete it (TEAM-63); everybody else sees who is in it.
 */
export function OrganizationSettings() {
  const { user } = useSession();
  const owner = user.orgRole === 'owner';

  return (
    <>
      <OrganizationName />
      {owner ? (
        <>
          <People />
          <JoinRequestsCard />
          <JoinCodeCard />
          <OrgStorageCard />
          <OrgExportCard />
          <DeleteOrganizationCard />
        </>
      ) : (
        <Members />
      )}
    </>
  );
}

function OrganizationName() {
  const { boot, user, refresh } = useSession();
  const owner = user.orgRole === 'owner';
  const current = boot.org?.name ?? '';
  const [name, setName] = useState(current);
  const [busy, run] = useBusy();

  // A rename in another tab, or by another owner, arrives with the bootstrap. It does not take the place
  // of a name being typed.
  const before = useRef(current);
  useEffect(() => {
    const was = before.current;

    before.current = current;
    setName((typed) => (typed === was ? current : typed));
  }, [current]);

  function save(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.patch<Organization>('/api/org', { name });
      await refresh();
    }, t('Saved'));
  }

  return (
    <SettingsCard title={t('Organization')} lead={owner ? t('The name everybody in the organization sees, and that invitations and requests to join show.') : undefined}>
      {owner ? (
        <form className="inline-form" onSubmit={save}>
          <input className="input" required maxLength={80} aria-label={t('Name')} value={name} onChange={(event) => setName(event.target.value)} />
          <Button variant="primary" type="submit" disabled={busy || name.trim() === '' || name.trim() === current}>
            {t('Save')}
          </Button>
        </form>
      ) : (
        <Field label={t('Name')}>
          <strong>{current}</strong>
        </Field>
      )}
    </SettingsCard>
  );
}

/** Who is in the organization and what they are in it, for a member to read. */
function Members() {
  const { boot } = useSession();
  const people = boot.users.filter((person) => person.active);

  return (
    <SettingsCard title={t('People')} lead={t('Everyone in this organization. Owners run it: its people, settings and every project.')}>
      <table className="table table-plain people-table">
        <tbody>
          {people.map((person) => (
            <tr key={person.id}>
              <td>
                <span className="with-avatar">
                  <Avatar user={person} size={24} />
                  <span>{person.name}</span>
                </span>
              </td>
              <td className="cell-actions">{person.orgRole === 'owner' ? <Tag tone="blue">{t('Owner')}</Tag> : <Tag>{t('Member')}</Tag>}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </SettingsCard>
  );
}
