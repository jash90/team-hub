import { useCallback, useEffect, useState, type FormEvent } from 'react';

import { api, errorMessage } from '../api.ts';
import type { AccountDeletion } from '../bindings/AccountDeletion.ts';
import type { AccountDeletionOrganization } from '../bindings/AccountDeletionOrganization.ts';
import { changeSession } from '../drafts.ts';
import { formatDateTime, t } from '../i18n/index.ts';
import { translateServer } from '../i18n/server.ts';
import { navigate } from '../router.tsx';
import { switchOrg, useSession } from '../session.tsx';
import { Button, Dialog, ErrorNote, Field, SettingsCard, SkeletonRows, attempt, useBusy } from './ui.tsx';

/** The organizations that go with the account, which whoever deletes it says yes to. */
export const goingWith = (plan: AccountDeletion): AccountDeletionOrganization[] => plan.organizations.filter((organization) => organization.outcome === 'deleted');

/** Whether something has to be settled before the account can be deleted. */
export const isRefused = (plan: AccountDeletion): boolean => plan.lastOperator || plan.organizations.some((organization) => organization.outcome === 'refused');

const namesOf = (organizations: AccountDeletionOrganization[]): string => organizations.map((organization) => organization.name).join(', ');

function fate({ outcome, reason, deleteAfter }: AccountDeletionOrganization): string {
  switch (outcome) {
    case 'refused':
      return translateServer(reason ?? '');
    case 'deleted':
      return t('It is deleted together with the account, since nobody else can sign in to it. Access to it ends now and nobody can take that back. Its data goes for good after 7 days, and within 30 more days from the copies of the database the server makes by itself. Backup copies kept by the instance’s operator may last longer.');
    case 'leaves':
      if (deleteAfter) {
        return t('It is to be deleted after {date} already. Without this account, only another of its owners can take that back.', { date: formatDateTime(deleteAfter) });
      }

      return t('It stays, with the issues, comments and files written there, signed “Deleted account”.');
  }
}

/**
 * What deleting an account does to each organization, or what refuses it for now, as the server says
 * it (TEAM-184). `onOpen` leads to the settings of one that needs something settled first.
 */
export function AccountDeletionPlan({ plan, onOpen }: { plan: AccountDeletion; onOpen?: (id: number) => void }) {
  return (
    <>
      {plan.lastOperator && (
        <p className="note">
          <span>{t('This is the last administrator of this instance who can sign in. Make somebody else one first, under Organization in Settings.')}</span>
        </p>
      )}
      {plan.organizations.map((organization) => (
        <div key={organization.id} className={organization.outcome === 'leaves' ? undefined : organization.outcome === 'refused' ? 'note' : 'note note-error'}>
          <span>
            <strong>{organization.name}</strong>
            <br />
            {fate(organization)}
            {organization.outcome === 'leaves' && organization.endsAtlassian && (
              <> {t('It reaches Jira and Confluence with this account’s access to Atlassian: that stops until an owner connects it again.')}</>
            )}
            {organization.outcome === 'refused' && onOpen && (
              <>
                <br />
                <button type="button" className="link-button" onClick={() => onOpen(organization.id)}>
                  {t('Open its settings')}
                </button>
              </>
            )}
          </span>
        </div>
      ))}
      {plan.endsAtlassianElsewhere && (
        <p>{t('An organization that is not shown here reaches Jira or Confluence with this account’s access to Atlassian: that stops until one of its owners connects it again.')}</p>
      )}
    </>
  );
}

/** Deleting one's own account, at the end of the profile (TEAM-184). */
export function DeleteAccountCard() {
  const { boot } = useSession();
  const [asking, setAsking] = useState(false);

  // Its people and its deletion are both on the organization's page.
  function open(id: number): void {
    if (id === boot.org?.id) {
      navigate('/settings/organization');
    } else {
      void attempt(() => switchOrg(id, '/settings/organization'));
    }
  }

  return (
    <SettingsCard
      title={t('Delete your account')}
      lead={t('Your account goes at once, with everything that is only yours, and nobody can bring it back. What you did in your organizations stays there, signed “Deleted account”.')}
    >
      <div>
        <Button variant="danger" onClick={() => setAsking(true)}>
          {t('Delete account')}
        </Button>
      </div>
      {asking && <DeleteAccountDialog onOpen={open} onClose={() => setAsking(false)} />}
    </SettingsCard>
  );
}

/**
 * Says what goes, what stays and what happens to each organization, before the password is asked for.
 * While something refuses the deletion there is nothing to type: the dialog says what to settle first.
 */
export function DeleteAccountDialog({ onOpen, onClose }: { onOpen?: (id: number) => void; onClose: () => void }) {
  const [plan, setPlan] = useState<AccountDeletion | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    api
      .get<AccountDeletion>('/api/me/deletion')
      .then((loaded) => setPlan(loaded))
      .catch((caught) => setError(errorMessage(caught)));
  }, []);

  useEffect(load, [load]);

  if (!plan) {
    return (
      <Dialog title={t('Delete your account?')} onClose={onClose} footer={<Button onClick={onClose}>{t('Cancel')}</Button>}>
        {error ? <ErrorNote message={error} /> : <SkeletonRows rows={3} />}
      </Dialog>
    );
  }

  return <DeleteAccountForm key={namesOf(goingWith(plan))} plan={plan} onOpen={onOpen} onRefused={load} onClose={onClose} />;
}

/** The dialog once the plan is there. `onRefused` reads the plan again: it may have changed. */
function DeleteAccountForm({ plan, onOpen, onRefused, onClose }: { plan: AccountDeletion; onOpen?: (id: number) => void; onRefused: () => void; onClose: () => void }) {
  const [password, setPassword] = useState('');
  const [agreed, setAgreed] = useState(false);
  const [busy, run] = useBusy();
  const going = goingWith(plan);
  const refused = isRefused(plan);

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      try {
        if (!(await changeSession(() => api.post('/api/me/deletion', { password, organizations: going.map((organization) => organization.id) })))) {
          return;
        }
      } catch (caught) {
        onRefused();
        throw caught;
      }

      // Signed out with it: the whole page, its live stream too, starts again.
      window.location.replace('/login');
    });
  }

  return (
    <Dialog
      title={t('Delete your account?')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{refused ? t('Close') : t('Cancel')}</Button>
          {!refused && (
            <Button variant="danger" type="submit" form="delete-account" disabled={busy || password === '' || (going.length > 0 && !agreed)}>
              {t('Delete account')}
            </Button>
          )}
        </>
      }
    >
      <form id="delete-account" className="form" onSubmit={submit}>
        <DeleteAccountFields plan={plan} onOpen={onOpen} agreed={agreed} onAgree={setAgreed} password={password} onPassword={setPassword} />
      </form>
    </Dialog>
  );
}

type Fields = {
  plan: AccountDeletion;
  onOpen?: (id: number) => void;
  agreed: boolean;
  onAgree: (agreed: boolean) => void;
  password: string;
  onPassword: (password: string) => void;
};

/** What the dialog says, and asks for while nothing refuses the deletion. */
export function DeleteAccountFields({ plan, onOpen, agreed, onAgree, password, onPassword }: Fields) {
  const going = goingWith(plan);

  if (isRefused(plan)) {
    return (
      <>
        <p>{t('Your account cannot be deleted yet. Settle this first:')}</p>
        <AccountDeletionPlan plan={plan} onOpen={onOpen} />
      </>
    );
  }

  return (
    <>
      <p>{t('The account goes at once, and nobody can bring it back.')}</p>
      <AccountDeletionPlan plan={plan} />
      <p>
        {t('What is only yours goes at once: your password, sessions, API tokens, connected apps, runners and keys, the GitHub account you linked, your mail settings, notifications and the filters nobody else sees. What you asked an agent or a test runner for and is not done yet is called off.')}
      </p>
      <p className="muted">
        {t('Your name and e-mail address stay for a time in copies: in the audit logs of your organizations for up to a year, in the steps of agent runs for up to 90 days after a run ends, in archives of the organizations’ data for up to 7 days, in the copies of the database the server makes by itself for up to 30 days, in backup copies kept by the instance’s operator, which may last longer, and in mail already sent. What stays for good: the names of your runners, often the name of a computer, on the runs they did; what people and agents wrote; and what came from Jira, Confluence and GitHub.')}
      </p>
      {going.length > 0 && (
        <label className="check">
          <input type="checkbox" required checked={agreed} onChange={(event) => onAgree(event.target.checked)} />
          <span>{t('Delete with my account, for good: {names}', { names: namesOf(going) })}</span>
        </label>
      )}
      <Field label={t('Current password')}>
        <input className="input" type="password" required autoComplete="current-password" value={password} onChange={(event) => onPassword(event.target.value)} />
      </Field>
    </>
  );
}
