import { useState } from 'react';

import { api } from '../api.ts';
import type { Lobby } from '../bindings/Lobby.ts';
import type { User } from '../bindings/User.ts';
import { Button, Field, type attempt } from '../components/ui.tsx';
import { formatDate, t } from '../i18n/index.ts';
import { AuthForm } from './auth.tsx';

// What the lobby has beside the ways into an organization for somebody who is in one already, and whose password opens
// only their own account: the organization lets its members in only with a company account (TEAM-220).

type Acting = { busy: boolean; run: typeof attempt };

/** The way into the organizations the person is in: the company's page, or the organization itself once a password opens it. */
export function CompanyDoors({ lobby, busy, run, onCompany }: Acting & { lobby: Lobby; onCompany: () => void }) {
  const { opens, companyOnly } = lobby;

  return (
    <>
      {opens && (
        <Button
          variant="primary"
          disabled={busy}
          onClick={() =>
            void run(async () => {
              await api.post('/api/session/org', { orgId: opens.id });
              window.location.replace('/');
            })
          }
        >
          {t('Open {organization}', { organization: opens.name })}
        </Button>
      )}
      {companyOnly.length > 0 && (
        <Button disabled={busy} onClick={onCompany}>
          {t('Sign in with your company')}
        </Button>
      )}
    </>
  );
}

/** Invitations the person answers here: the profile, which has them otherwise, is an organization's page. */
export function OwnInvitations({ lobby, busy, run, onChange }: Acting & { lobby: Lobby; onChange: () => Promise<void> }) {
  if (lobby.invitations.length === 0) {
    return null;
  }

  return (
    <div className="form">
      <strong>{t('Invitations')}</strong>
      {lobby.invitations.map(({ orgId, organization, invitedBy, expiresAt }) => (
        <div key={orgId}>
          <span>{organization}</span>{' '}
          <span className="muted">
            {invitedBy ? t('from {name}', { name: invitedBy }) : ''} · {t('until {date}', { date: formatDate(expiresAt) })}
          </span>
          <div className="inline-form">
            <Button
              size="sm"
              variant="primary"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  try {
                    await api.post(`/api/me/invitations/${orgId}/accept`, {});
                  } catch (reason) {
                    // They may be in it all the same, where it wants a company account too: that page comes next.
                    await onChange();
                    throw reason;
                  }

                  window.location.replace('/');
                })
              }
            >
              {t('Accept')}
            </Button>
            <Button
              size="sm"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await api.del(`/api/me/invitations/${orgId}`);
                  await onChange();
                })
              }
            >
              {t('Decline')}
            </Button>
          </div>
        </div>
      ))}
    </div>
  );
}

/** The name, the address and the password, as the profile changes them. */
export function OwnAccount({ user, busy, run, onChange }: Acting & { user: User; onChange: () => Promise<void> }) {
  const [form, setForm] = useState({ name: user.name, email: user.email });
  const [emailPassword, setEmailPassword] = useState('');
  const [passwords, setPasswords] = useState({ currentPassword: '', password: '' });
  const movesAddress = form.email.trim().toLowerCase() !== user.email.toLowerCase();

  async function save(): Promise<void> {
    await api.patch('/api/me', movesAddress ? { ...form, currentPassword: emailPassword } : form);
    setEmailPassword('');
    await onChange();
  }

  async function changePassword(): Promise<void> {
    await api.patch('/api/me', passwords);
    setPasswords({ currentPassword: '', password: '' });
  }

  return (
    <>
      <AuthForm
        run={run}
        onSubmit={save}
        done={t('Saved')}
        button={
          <Button type="submit" disabled={busy}>
            {t('Save')}
          </Button>
        }
      >
        <Field label={t('Name')}>
          <input className="input" required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} autoComplete="name" />
        </Field>
        <Field label={t('E-mail')}>
          <input className="input" type="email" required value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} autoComplete="email" />
        </Field>
        {movesAddress && (
          <Field label={t('Current password')} hint={t('Needed to change the address. Other sessions end once it is changed.')}>
            <input className="input" type="password" required value={emailPassword} onChange={(event) => setEmailPassword(event.target.value)} autoComplete="current-password" />
          </Field>
        )}
      </AuthForm>
      <AuthForm
        run={run}
        onSubmit={changePassword}
        done={t('Password changed')}
        button={
          <Button type="submit" disabled={busy || passwords.password.length < 8 || !passwords.currentPassword}>
            {t('Change password')}
          </Button>
        }
      >
        <Field label={t('Current password')}>
          <input className="input" type="password" value={passwords.currentPassword} onChange={(event) => setPasswords({ ...passwords, currentPassword: event.target.value })} autoComplete="current-password" />
        </Field>
        <Field label={t('New password')}>
          <input className="input" type="password" minLength={8} value={passwords.password} onChange={(event) => setPasswords({ ...passwords, password: event.target.value })} autoComplete="new-password" />
        </Field>
      </AuthForm>
    </>
  );
}
