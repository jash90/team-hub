import { useState, type FormEvent } from 'react';

import { api } from '../../api.ts';
import type { PendingInvitation } from '../../bindings/PendingInvitation.ts';
import type { Project } from '../../bindings/Project.ts';
import type { ProjectRole } from '../../bindings/ProjectRole.ts';
import { AskButton, Avatar, Button, Picker, Tag, toast, useBusy } from '../../components/ui.tsx';
import { currentLanguage, t } from '../../i18n/index.ts';
import { useRemote, useSession } from '../../session.tsx';
import { HandoverDialog, PendingInvitations, type Invited } from '../settings-people.tsx';
import { Card, useChange } from './parts.tsx';

const ROLES: { value: ProjectRole; label: string }[] = [
  { value: 'admin', label: 'Administrator' },
  { value: 'member', label: 'Member' },
  { value: 'viewer', label: 'Viewer' },
];

export function Members({ project }: { project: Project }) {
  const { boot, userById } = useSession();
  const change = useChange();
  const [adding, setAdding] = useState<number | null>(null);
  const base = `/api/projects/${project.key}/members`;
  const outsiders = boot.users.filter((user) => user.active && !project.members.some((member) => member.userId === user.id));

  return (
    <Card
      title={t('Members')}
      lead={project.isPrivate ? t('Only these people can see this project.') : t('Everyone signed in can work in this project. Listing someone here changes what they may do: viewers only read, administrators configure.')}
    >
      <table className="table table-plain people-table">
        <tbody>
          {project.members.map((member) => {
            const person = userById(member.userId);

            return (
              <tr key={member.userId}>
                <td>
                  <span className="with-avatar">
                    <Avatar user={person} size={24} />
                    {person?.name ?? '?'}
                    {project.leadId === member.userId && <Tag tone="purple">{t('lead')}</Tag>}
                  </span>
                </td>
                <td>
                  <Picker value={member.role} options={ROLES.map((role) => ({ value: role.value, label: t(role.label) }))} onChange={(role) => void change(() => api.put(`${base}/${member.userId}`, { role }))} />
                </td>
                <td className="cell-actions">
                  <AskButton
                    size="sm"
                    variant="ghost"
                    icon="x"
                    aria-label={t('Remove')}
                    question={{
                      title: t('Remove {name} from the project?', { name: person?.name ?? '?' }),
                      body: project.isPrivate ? t('They no longer see this project, unless they lead it or own the organization.') : t('They lose the role given here, but can still work in the project, like everyone signed in.'),
                      confirm: t('Remove'),
                    }}
                    onConfirm={() => change(() => api.put(`${base}/${member.userId}`, { role: null }))}
                  />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {outsiders.length > 0 && (
        <div className="inline-form">
          <Picker value={adding} placeholder={t('Add a person…')} options={outsiders.map((user) => ({ value: user.id as number | null, label: user.name, keywords: user.email }))} onChange={setAdding} />
          <Button
            icon="plus"
            disabled={adding === null}
            onClick={() =>
              void change(() => api.put(`${base}/${adding}`, { role: 'member' })).then(() => {
                setAdding(null);
                toast(t('Added'));
              })
            }
          >
            {t('Add')}
          </Button>
        </div>
      )}
      <ByEmail project={project} />
    </Card>
  );
}

/**
 * Adds whoever has an address: one of the organization's people at once, anybody else through an
 * invitation into the organization and this project, which only the organization's owners send and see.
 */
function ByEmail({ project }: { project: Project }) {
  const { user } = useSession();
  const change = useChange();
  const [email, setEmail] = useState('');
  const [role, setRole] = useState<ProjectRole>('member');
  const [handover, setHandover] = useState<Invited | null>(null);
  const [busy, run] = useBusy();
  const owner = user.orgRole === 'owner';
  const pending = useRemote(() => (owner ? api.get<PendingInvitation[]>('/api/invitations') : Promise.resolve([])), [owner]);
  const roles = ROLES.map((one) => ({ value: one.value, label: t(one.label) }));
  const roleHere = (invitation: PendingInvitation) => invitation.projects.find((one) => one.id === project.id)?.role;
  const invited = pending.data?.filter(roleHere) ?? [];

  async function add(address: string, as: ProjectRole): Promise<void> {
    const invitation = await api.post<Invited | null>(`/api/projects/${project.key}/members`, { email: address, role: as, language: currentLanguage() });

    if (invitation?.link) {
      setHandover(invitation);
    } else {
      toast(invitation ? t('Invitation sent to {email}', { email: invitation.email }) : t('Added'));
    }
  }

  async function submit(event: FormEvent): Promise<void> {
    event.preventDefault();
    await run(() =>
      change(async () => {
        await add(email, role);
        setEmail('');
      }),
    );
    pending.reload();
  }

  return (
    <>
      <h3 className="people-subtitle">{t('Add by e-mail address')}</h3>
      <p className="muted">
        {owner
          ? t('Somebody from this organization is added at once. Anybody else gets an invitation, and joins the organization and this project once they accept it.')
          : t('Adds somebody who is in this organization already. Only its owners invite new people.')}
      </p>
      <form className="inline-form" onSubmit={(event) => void submit(event)}>
        <input className="input" type="email" required aria-label={t('E-mail address')} placeholder={t('E-mail address')} value={email} onChange={(event) => setEmail(event.target.value)} />
        <Picker value={role} options={roles} onChange={setRole} label={t('Role')} />
        <Button type="submit" icon="plus" disabled={busy || !email.trim()}>
          {t('Add')}
        </Button>
      </form>
      {invited.length > 0 && (
        <PendingInvitations
          invitations={invited}
          lead={t('They join the organization and this project once they accept. Withdrawing the invitation takes back both.')}
          role={(invitation) => roles.find((one) => one.value === roleHere(invitation))?.label ?? ''}
          again={(invitation) => add(invitation.email, roleHere(invitation) ?? 'member')}
          onChanged={pending.reload}
        />
      )}
      {handover && <HandoverDialog invitation={handover} onClose={() => setHandover(null)} />}
    </>
  );
}
