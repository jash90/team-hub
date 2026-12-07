import { useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { Invitation } from '../bindings/Invitation.ts';
import type { PersonAccess } from '../bindings/PersonAccess.ts';
import type { User } from '../bindings/User.ts';
import { Avatar, Button, Dialog, Field, Picker, SettingsCard, Tag, attempt, toast, useBusy } from '../components/ui.tsx';
import { currentLanguage, formatDate, t, timeAgo } from '../i18n/index.ts';
import { Link } from '../router.tsx';
import { useRemote, useSession } from '../session.tsx';

/** What an import puts where Jira does not tell the address. */
const isPlaceholder = (email: string) => email.endsWith('.invalid');

export function People() {
  const { boot, refresh, user: me } = useSession();
  const [adding, setAdding] = useState(false);
  const [inviting, setInviting] = useState<User | null>(null);
  const [resetting, setResetting] = useState<User | null>(null);
  const access = useRemote(() => api.get<PersonAccess[]>('/api/admin/access'), []);
  // Whether invitations can go out; the mail settings themselves are the instance's administrator's.
  const mail = useRemote(() => api.get<{ ready: boolean }>('/api/invitations/ready'), []);
  const ready = mail.data?.ready ?? false;
  const operator = me.role === 'admin';

  async function change(user: User, patch: Record<string, unknown>): Promise<void> {
    await attempt(() => api.patch(`/api/users/${user.id}`, patch));
    await refresh();
    access.reload();
  }

  /** Takes somebody out of this organization; their account and their other organizations stay. */
  async function remove(user: User): Promise<void> {
    if (!window.confirm(t('Remove {name} from this organization? They keep their account and stay on the issues they worked on, as a former member.', { name: user.name }))) {
      return;
    }

    await attempt(() => api.del(`/api/users/${user.id}/membership`));
    await refresh();
    access.reload();
  }

  async function withdraw(user: User): Promise<void> {
    await attempt(() => api.del(`/api/users/${user.id}/invitation`));
    access.reload();
  }

  return (
    <SettingsCard
      title={t('People')}
      lead={t('Everyone in this organization. Owners run it: its people, settings and every project. Somebody an import brought gets in through an invitation: they set a password and find their issues and comments on the account.')}
      action={
        <Button icon="plus" onClick={() => setAdding(true)}>
          {t('Add person')}
        </Button>
      }
    >
      {mail.data && !ready && (
        <div className="note people-note" role="status">
          <span>{operator ? t('To invite people, first set up sending e-mail.') : t('To invite people, the administrator of this instance first sets up sending e-mail.')}</span>
          {operator && <Link href="/settings/mail">{t('Set up e-mail')}</Link>}
        </div>
      )}
      <table className="table table-plain people-table">
        <tbody>
          {boot.users.map((user) => {
            const own = access.data?.find((one) => one.userId === user.id);
            const invitation = own?.invitation ?? null;
            // An account that administers the instance is invited by its administrator alone.
            // Switching somebody off or removing them is this organization's, whoever they are.
            const instances = user.role === 'admin' && !operator;
            const invitable = own !== undefined && user.id !== me.id && !instances && !(user.active && own.hasPassword);
            // Somebody who signs in now gets a link to set a new password, in their own mailbox.
            const resettable = own !== undefined && user.id !== me.id && user.active && own.hasPassword;
            const pending = invitation?.kind === 'password' ? null : invitation;

            return (
              <tr key={user.id} className={user.active || invitation ? undefined : 'row-muted'}>
                <td>
                  <span className="with-avatar">
                    <Avatar user={user} size={26} />
                    <span>
                      <strong>{user.name}</strong>
                      <br />
                      <span className="muted">{isPlaceholder(user.email) ? t('no e-mail address') : user.email}</span>
                    </span>
                  </span>
                </td>
                <td>
                  <Picker
                    value={user.orgRole ?? 'member'}
                    disabled={user.id === me.id}
                    options={[
                      { value: 'owner', label: t('Owner') },
                      { value: 'member', label: t('Member') },
                    ]}
                    onChange={(orgRole) => void change(user, { orgRole })}
                  />
                  {user.role === 'admin' && (
                    <>
                      {' '}
                      <Tag>{t('instance administrator')}</Tag>
                    </>
                  )}
                </td>
                <td>
                  {user.active ? <Tag tone="green">{t('active')}</Tag> : !invitation && <Tag>{t('deactivated')}</Tag>}
                  {invitation && <InvitationTag invitation={invitation} />}
                </td>
                <td className="cell-actions">
                  {invitable && (
                    <Button size="sm" variant={pending ? 'default' : 'primary'} disabled={!ready} onClick={() => setInviting(user)}>
                      {pending ? t('Invite again') : t('Invite')}
                    </Button>
                  )}
                  {resettable && (
                    <Button size="sm" disabled={!ready} onClick={() => setResetting(user)}>
                      {invitation ? t('Send password link again') : t('Send password link')}
                    </Button>
                  )}
                  {invitation && (
                    <Button size="sm" onClick={() => void withdraw(user)}>
                      {t('Withdraw')}
                    </Button>
                  )}
                  {user.id !== me.id && !pending && (
                    <Button size="sm" onClick={() => void change(user, { active: !user.active })}>
                      {user.active ? t('Deactivate') : t('Reactivate')}
                    </Button>
                  )}
                  {user.id !== me.id && (
                    <Button size="sm" variant="danger" onClick={() => void remove(user)}>
                      {t('Remove from organization')}
                    </Button>
                  )}
                  {operator && user.id !== me.id && (
                    <Button size="sm" onClick={() => void change(user, { role: user.role === 'admin' ? 'member' : 'admin' })}>
                      {user.role === 'admin' ? t('Remove instance administrator') : t('Make instance administrator')}
                    </Button>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {adding && <AddPersonDialog mailReady={ready} onClose={() => setAdding(false)} onAdded={access.reload} />}
      {inviting && (
        <InviteDialog
          user={inviting}
          access={access.data?.find((one) => one.userId === inviting.id) ?? null}
          onClose={() => setInviting(null)}
          onSent={access.reload}
        />
      )}
      {resetting && <PasswordLinkDialog user={resetting} onClose={() => setResetting(null)} onSent={access.reload} />}
    </SettingsCard>
  );
}

function InvitationTag({ invitation }: { invitation: Invitation }) {
  const over = new Date(invitation.expiresAt).getTime() < Date.now();
  const reset = invitation.kind === 'password';
  const label = reset ? (over ? t('password link expired') : t('password link sent')) : over ? t('invitation expired') : t('invited');

  return (
    <span className="people-invitation">
      <Tag tone={over ? 'amber' : 'blue'}>{label}</Tag>
      <span className="muted">
        {invitation.email} · {timeAgo(invitation.sentAt)}
        {!over && <> · {t('until {date}', { date: formatDate(invitation.expiresAt) })}</>}
      </span>
    </span>
  );
}

function InviteDialog({ user, access, onClose, onSent }: { user: User; access: PersonAccess | null; onClose: () => void; onSent: () => void }) {
  const invitation = access?.invitation ?? null;
  // Somebody who signed in before is invited back at their own address only.
  const fixed = access?.hasPassword ?? false;
  const [email, setEmail] = useState(fixed ? user.email : (invitation?.email ?? (isPlaceholder(user.email) ? '' : user.email)));
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(
      async () => {
        await api.post(`/api/users/${user.id}/invitation`, { email, language: currentLanguage() });
        onSent();
        onClose();
      },
      t('Invitation sent to {email}', { email }),
    );
  }

  return (
    <Dialog
      title={t('Invite {name}', { name: user.name })}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="invite-person" disabled={busy || !email.trim()}>
            {busy ? t('Sending…') : t('Send invitation')}
          </Button>
        </>
      }
    >
      <form id="invite-person" className="form" onSubmit={submit}>
        <p className="muted">{t('They get a link for setting a password. It works for 7 days and once; the account starts working when they use it.')}</p>
        <Field
          label={t('E-mail')}
          hint={
            fixed
              ? t('This person has signed in before, so the invitation goes to the address of their account.')
              : isPlaceholder(user.email)
                ? t('Jira did not tell this person’s address. Whoever reads mail at this one gets the account.')
                : undefined
          }
        >
          <input className="input" type="email" autoFocus required readOnly={fixed} value={email} onChange={(event) => setEmail(event.target.value)} />
        </Field>
        {invitation && <p className="muted">{t('The link sent before stops working.')}</p>}
      </form>
    </Dialog>
  );
}

/** Sends a link to set a new password to the person's own address, not to whoever asks for it. */
function PasswordLinkDialog({ user, onClose, onSent }: { user: User; onClose: () => void; onSent: () => void }) {
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(
      async () => {
        await api.post(`/api/users/${user.id}/password-link`, { language: currentLanguage() });
        onSent();
        onClose();
      },
      t('Password link sent to {email}', { email: user.email }),
    );
  }

  return (
    <Dialog
      title={t('New password for {name}', { name: user.name })}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="password-link" disabled={busy}>
            {busy ? t('Sending…') : t('Send link')}
          </Button>
        </>
      }
    >
      <form id="password-link" className="form" onSubmit={submit}>
        <p>{t('A link to set a new password goes to {email}. Only whoever reads that mailbox can use it.', { email: user.email })}</p>
        <p className="muted">{t('It works for 7 days and once. Setting the password signs them out everywhere and revokes their API tokens, so runners and the desktop app need connecting again. Until then their current password keeps working.')}</p>
      </form>
    </Dialog>
  );
}

function AddPersonDialog({ mailReady, onClose, onAdded }: { mailReady: boolean; onClose: () => void; onAdded: () => void }) {
  const { boot, refresh } = useSession();
  const [form, setForm] = useState({ name: '', email: '', password: '', orgRole: 'member' });
  const [busy, run] = useBusy();
  const invites = mailReady && form.password === '';

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      const user = await api.post<User>('/api/users', { ...form, password: form.password || null });
      // Somebody who left the organization, or was removed from it, is taken back with the
      // account they have: their name and password stay theirs, so one who can sign in already
      // gets no invitation (the server would refuse it).
      const returning = boot.formerUsers.some((former) => former.id === user.id);

      // The account is there from here on, whatever becomes of the message.
      try {
        if (returning) {
          const access = await api.get<PersonAccess[]>('/api/admin/access');
          const signsIn = user.active && (access.find((one) => one.userId === user.id)?.hasPassword ?? false);

          if (invites && !signsIn) {
            await api.post(`/api/users/${user.id}/invitation`, { email: form.email, language: currentLanguage() });
            toast(t('Invitation sent to {email}', { email: form.email }));
          } else {
            toast(t('{name} is back in this organization', { name: user.name }));
          }
        } else if (invites) {
          await api.post(`/api/users/${user.id}/invitation`, { email: form.email, language: currentLanguage() });
          toast(t('Invitation sent to {email}', { email: form.email }));
        } else {
          toast(t('Account created'));
        }
      } finally {
        await refresh();
        onAdded();
        onClose();
      }
    });
  }

  return (
    <Dialog
      title={t('Add person')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="add-person" disabled={busy}>
            {invites ? t('Create account and invite') : t('Create account')}
          </Button>
        </>
      }
    >
      <form id="add-person" className="form" onSubmit={submit}>
        <Field label={t('Name')}>
          <input className="input" autoFocus required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} />
        </Field>
        <Field label={t('E-mail')}>
          <input className="input" type="email" required value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} />
        </Field>
        <Field label={t('Initial password')} hint={mailReady ? t('Leave blank to send an invitation instead.') : t('Give it to them directly; they can change it in their profile.')}>
          <input className="input" required={!mailReady} minLength={8} value={form.password} onChange={(event) => setForm({ ...form, password: event.target.value })} />
        </Field>
        <Field label={t('Role')}>
          <Picker
            value={form.orgRole}
            options={[
              { value: 'member', label: t('Member') },
              { value: 'owner', label: t('Owner') },
            ]}
            onChange={(orgRole) => setForm({ ...form, orgRole })}
          />
        </Field>
      </form>
    </Dialog>
  );
}
