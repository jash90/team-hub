import { useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import { Button, SettingsCard, useBusy } from '../components/ui.tsx';
import { changeSession } from '../drafts.ts';
import { formatSize, t } from '../i18n/index.ts';
import { useSession } from '../session.tsx';
import { ConfirmAddressNote, addressUnconfirmed } from './auth.tsx';

/**
 * On the Organizations tab (TEAM-186): the instance's administrator founds an organization for
 * somebody else to run. They invite its real owner as any owner does and leave, so the card says all
 * three steps, and the form opens the first screen the next one is on.
 */
export function FoundForOthersCard() {
  const { boot } = useSession();

  return (
    <SettingsCard
      title={t('Found an organization')}
      lead={t('For a department, or another company on this instance. You found it and become its owner. Then invite the person who will run it, as an owner, and once they are in, leave it in your profile.')}
    >
      <p className="muted settings-lead">
        {t('It starts empty, with the default limits of this instance and {size} of room for files; both can be changed for it under Limits and Storage. You can found one also while registration is closed.', {
          size: formatSize(boot.newOrgQuotaBytes ?? 0, 2),
        })}
      </p>
      <FoundForm />
    </SettingsCard>
  );
}

/** On the profile of a member who may found an organization of their own: while registration is open, once. */
export function FoundOwnCard() {
  const { boot } = useSession();

  return (
    <SettingsCard
      title={t('Found an organization')}
      lead={`${t('You become its owner. It starts empty.')} ${t('It has {size} of room for files.', { size: formatSize(boot.newOrgQuotaBytes ?? 0, 2) })} ${t('An account founds one; the organizations you are in stay as they are.')}`}
    >
      <FoundForm />
    </SettingsCard>
  );
}

/** The new organization opens on the page of its people, where its founder invites somebody next. */
function FoundForm() {
  const { user } = useSession();
  const [name, setName] = useState('');
  // While the instance sends mail, a member founds once their address is confirmed (TEAM-64).
  const [unconfirmed, setUnconfirmed] = useState(false);
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      try {
        if (!(await changeSession(() => api.post('/api/orgs', { name })))) {
          return;
        }
      } catch (caught) {
        if (!addressUnconfirmed(caught)) {
          throw caught;
        }

        setUnconfirmed(true);
        return;
      }
      // The session acts in the new organization now, under a new token.
      window.location.replace('/settings/organization');
    });
  }

  return (
    <form className="inline-form" onSubmit={submit}>
      <input className="input" required maxLength={80} aria-label={t('Organization name')} placeholder={t('Organization name')} value={name} onChange={(event) => setName(event.target.value)} />
      <Button type="submit" variant="primary" disabled={busy || !name.trim()}>
        {t('Found an organization')}
      </Button>
      {unconfirmed && <ConfirmAddressNote email={user.email} founding />}
    </form>
  );
}
