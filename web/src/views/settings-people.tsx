import { useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { Invitation } from '../bindings/Invitation.ts';
import type { PendingInvitation } from '../bindings/PendingInvitation.ts';
import type { PersonAccess } from '../bindings/PersonAccess.ts';
import type { User } from '../bindings/User.ts';
import { Avatar, Button, ConfirmDialog, Dialog, Field, Menu, Picker, SettingsCard, Tag, attempt, toast, useBusy, type MenuItem } from '../components/ui.tsx';
import { currentLanguage, formatDate, t, timeAgo } from '../i18n/index.ts';
import { Link } from '../router.tsx';
import { useRemote, useSession } from '../session.tsx';
import { addPersonMode } from '../signup.ts';

/** An invitation with its link, when no letter carried it: the owner gives it to the person themselves. */
export type Invited = PendingInvitation & { link?: string };

/** What an import puts where Jira does not tell the address. */
const isPlaceholder = (email: string) => email.endsWith('.invalid');

export function People() {
  const { boot, refresh, user: me } = useSession();
  const [adding, setAdding] = useState(false);
  const [inviting, setInviting] = useState<User | null>(null);
  const [resetting, setResetting] = useState<User | null>(null);
  const [handover, setHandover] = useState<Invited | null>(null);
  const [asking, setAsking] = useState<{ user: User; about: 'deactivate' | 'administrator' } | null>(null);
  // Again when the instance's administrator suspends or restores somebody here (TEAM-181).
  const access = useRemote(() => api.get<PersonAccess[]>('/api/admin/access'), [], (event) => event.kind === 'member.suspension');
  // Invitations sent to addresses: what was typed, until the person accepts and joins.
  const pending = useRemote(() => api.get<PendingInvitation[]>('/api/invitations'), []);
  // Whether invitations can go out; the mail settings themselves are the instance's administrator's.
  const mail = useRemote(() => api.get<{ ready: boolean; invitesOnly?: boolean }>('/api/invitations/ready'), []);
  const ready = mail.data?.ready ?? false;
  // Owners of an organization founded through registration invite everybody, typing no password.
  const invitesOnly = mail.data?.invitesOnly ?? false;
  const operator = me.role === 'admin';

  /** Tells where the invitation went, or shows its link to hand over. Which address has an account is not told. */
  function invited(invitation: Invited): void {
    if (invitation.link) {
      setHandover(invitation);
    } else {
      toast(t('Invitation sent to {email}', { email: invitation.email }));
    }
  }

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
          <span>{t('This instance sends no e-mail. When you invite somebody new, you get a link and hand it over yourself. People on this list are invited, and get links to set a password, once e-mail is set up.')}</span>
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
            // Nobody here lets a suspended person back in: the instance's administrator restores them.
            const suspended = own?.suspended ?? false;
            const invitable = own !== undefined && user.id !== me.id && !instances && !suspended && !(user.active && own.hasPassword);
            // Somebody who signs in now gets a link to set a new password, in their own mailbox.
            const resettable = own !== undefined && user.id !== me.id && !suspended && user.active && own.hasPassword;
            const pending = invitation?.kind === 'password' ? null : invitation;

            return (
              <tr key={user.id} className={user.active || invitation || suspended ? undefined : 'row-muted'}>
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
                  {suspended ? <SuspendedTag /> : user.active ? <Tag tone="green">{t('active')}</Tag> : !invitation && <Tag>{t('deactivated')}</Tag>}
                  {invitation && <InvitationTag invitation={invitation} />}
                </td>
                <td className="cell-actions">
                  <PersonActions
                    main={
                      invitable
                        ? { label: pending ? t('Invite again') : t('Invite'), primary: !pending, disabled: !ready, onSelect: () => setInviting(user) }
                        : resettable
                          ? { label: invitation ? t('Send password link again') : t('Send password link'), disabled: !ready, onSelect: () => setResetting(user) }
                          : null
                    }
                    more={[
                      ...(invitable && resettable
                        ? [{ label: invitation ? t('Send password link again') : t('Send password link'), disabled: !ready, onSelect: () => setResetting(user) }]
                        : []),
                      ...(invitation ? [{ label: t('Withdraw'), onSelect: () => void withdraw(user) }] : []),
                      ...(user.id !== me.id && !pending && !suspended ? [{ label: user.active ? t('Deactivate') : t('Reactivate'), onSelect: () => (user.active ? setAsking({ user, about: 'deactivate' }) : void change(user, { active: true })) }] : []),
                      ...(operator && user.id !== me.id && !suspended
                        ? [
                            {
                              label: user.role === 'admin' ? t('Remove instance administrator') : t('Make instance administrator'),
                              onSelect: () => (user.role === 'admin' ? void change(user, { role: 'member' }) : setAsking({ user, about: 'administrator' })),
                            },
                          ]
                        : []),
                      // The destructive action comes last.
                      ...(user.id !== me.id ? [{ label: t('Remove from organization'), danger: true, onSelect: () => void remove(user) }] : []),
                    ]}
                  />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {pending.data && pending.data.length > 0 && (
        <PendingInvitations
          invitations={pending.data}
          lead={t('They join once they accept. Until then you see what you typed.')}
          role={(invitation) => (invitation.orgRole === 'owner' ? t('Owner') : t('Member'))}
          again={async ({ name, email, orgRole }) => invited(await api.post<Invited>('/api/invitations', { name, email, orgRole, language: currentLanguage() }))}
          onChanged={pending.reload}
        />
      )}
      {asking?.about === 'deactivate' && (
        <ConfirmDialog
          title={t('Deactivate {name}?', { name: asking.user.name })}
          body={t('They can no longer open this organization, until you reactivate them. Their issues and comments stay.')}
          confirm={t('Deactivate')}
          danger
          onConfirm={() => change(asking.user, { active: false })}
          onClose={() => setAsking(null)}
        />
      )}
      {asking?.about === 'administrator' && (
        <ConfirmDialog
          title={t('Make {name} an instance administrator?', { name: asking.user.name })}
          body={t('They will run the whole instance: every organization, its limits and its e-mail.')}
          confirm={t('Make instance administrator')}
          danger
          onConfirm={() => change(asking.user, { role: 'admin' })}
          onClose={() => setAsking(null)}
        />
      )}
      {adding && (
        <AddPersonDialog
          mailReady={ready}
          invitesOnly={invitesOnly}
          onClose={() => setAdding(false)}
          onInvited={invited}
          onAdded={() => {
            access.reload();
            pending.reload();
          }}
        />
      )}
      {inviting && (
        <InviteDialog
          user={inviting}
          access={access.data?.find((one) => one.userId === inviting.id) ?? null}
          onClose={() => setInviting(null)}
          onSent={access.reload}
        />
      )}
      {resetting && <PasswordLinkDialog user={resetting} onClose={() => setResetting(null)} onSent={access.reload} />}
      {handover && <HandoverDialog invitation={handover} onClose={() => setHandover(null)} />}
    </SettingsCard>
  );
}

/** The link of an invitation no letter carried, for the owner to give the person themselves. */
export function HandoverDialog({ invitation, onClose }: { invitation: Invited; onClose: () => void }) {
  return (
    <Dialog title={t('Invitation link')} onClose={onClose} footer={<Button onClick={onClose}>{t('Close')}</Button>}>
      <div className="form">
        <p>{t('No e-mail goes out, so give {email} this link yourself. Through it they join with the account they have, or set a password for a new one; it works once, for 7 days, and only while you own this organization.', { email: invitation.email })}</p>
        <input className="input" readOnly aria-label={t('Invitation link')} value={invitation.link} onFocus={(event) => event.target.select()} />
      </div>
    </Dialog>
  );
}

/** Somebody whose account the instance's administrator suspended (TEAM-181); why is not told here. */
export function SuspendedTag() {
  return (
    <span className="people-invitation">
      <Tag tone="red">{t('account suspended')}</Tag>
      <span className="muted">{t('by the administrator of this instance')}</span>
    </span>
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

/**
 * Invitations to addresses that have not been accepted. They show what the owner typed: whether
 * the address already has an account, here or in another organization, is not this page's to know.
 */
export function PendingInvitations({
  invitations,
  lead,
  role,
  again,
  onChanged,
}: {
  invitations: PendingInvitation[];
  lead: string;
  role: (invitation: PendingInvitation) => string;
  /** Sends the invitation again. */
  again: (invitation: PendingInvitation) => Promise<void>;
  onChanged: () => void;
}) {
  async function change(work: () => Promise<unknown>): Promise<void> {
    await attempt(work);
    onChanged();
  }

  return (
    <>
      <h3 className="people-subtitle">{t('Invited')}</h3>
      <p className="muted">{lead}</p>
      <table className="table table-plain people-table">
        <tbody>
          {invitations.map((invitation) => {
            const over = new Date(invitation.expiresAt).getTime() < Date.now();

            return (
              <tr key={invitation.email}>
                <td>
                  <strong>{invitation.name}</strong>
                  <br />
                  <span className="muted">{invitation.email}</span>
                </td>
                <td>{role(invitation)}</td>
                <td>
                  <span className="people-invitation">
                    <Tag tone={over ? 'amber' : 'blue'}>{over ? t('invitation expired') : t('invited')}</Tag>
                    <span className="muted">
                      {timeAgo(invitation.sentAt)}
                      {!over && <> · {t('until {date}', { date: formatDate(invitation.expiresAt) })}</>}
                    </span>
                  </span>
                </td>
                <td className="cell-actions">
                  <Button size="sm" onClick={() => void change(() => again(invitation))}>
                    {t('Invite again')}
                  </Button>
                  <Button size="sm" onClick={() => void change(() => api.del(`/api/invitations/pending/${encodeURIComponent(invitation.email)}`))}>
                    {t('Withdraw')}
                  </Button>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </>
  );
}

function AddPersonDialog({
  mailReady,
  invitesOnly,
  onClose,
  onInvited,
  onAdded,
}: {
  mailReady: boolean;
  invitesOnly: boolean;
  onClose: () => void;
  onInvited: (invitation: Invited) => void;
  onAdded: () => void;
}) {
  const { refresh } = useSession();
  const [form, setForm] = useState({ name: '', email: '', password: '', orgRole: 'member' });
  const [busy, run] = useBusy();
  const { invites, passwordField } = addPersonMode(invitesOnly, form.password);

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      let invitation: Invited | undefined;
      try {
        if (invites) {
          // Whether the address has an account already, here or elsewhere, the answer is the
          // same: the person joins once they accept.
          invitation = await api.post<Invited>('/api/invitations', { name: form.name, email: form.email, orgRole: form.orgRole, language: currentLanguage() });
        } else {
          // An address that has an account already becomes an invitation, and the password typed
          // here is not used: the account keeps its own.
          const added = await api.post<User | Invited>('/api/users', { ...form, language: currentLanguage() });

          if ('link' in added) {
            invitation = added;
          } else {
            toast('id' in added ? t('Account created') : t('{email} is invited and joins once they accept', { email: form.email }));
          }
        }
      } finally {
        await refresh();
        onAdded();
      }
      onClose();
      if (invitation) {
        onInvited(invitation);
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
            {!invites ? t('Create account') : mailReady ? t('Send invitation') : t('Get an invitation link')}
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
        {passwordField === 'hidden' ? (
          <p className="note">{t('In this organization people set their own password: they get an invitation by e-mail and join once they accept it.')}</p>
        ) : (
          <Field
            label={t('Initial password')}
            hint={
              mailReady
                ? t('Leave blank to send an invitation instead; they join once they accept it.')
                : t('Leave blank to get an invitation link, which you hand over yourself. Or type a password and give it to them directly; they can change it in their profile.')
            }
          >
            <input className="input" minLength={8} value={form.password} onChange={(event) => setForm({ ...form, password: event.target.value })} />
          </Field>
        )}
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

/**
 * A person's buttons: the one used most stays in the row, the others (the destructive one last)
 * are in a menu, so a row keeps to one line beside the name, role and state.
 */
function PersonActions({ main, more }: { main: { label: string; primary?: boolean; disabled?: boolean; onSelect: () => void } | null; more: MenuItem[] }) {
  return (
    <span className="person-actions">
      {main && (
        <Button size="sm" variant={main.primary ? 'primary' : 'default'} disabled={main.disabled} onClick={main.onSelect}>
          {main.label}
        </Button>
      )}
      {more.length > 0 && <Menu label={t('More')} items={more} />}
    </span>
  );
}
