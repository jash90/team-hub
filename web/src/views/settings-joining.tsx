import { useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { JoinRequest } from '../bindings/JoinRequest.ts';
import type { OwnJoinRequest } from '../bindings/OwnJoinRequest.ts';
import { Button, Picker, SettingsCard, copyText, useBusy } from '../components/ui.tsx';
import { t, timeAgo } from '../i18n/index.ts';
import { useRemote, useSession } from '../session.tsx';
import { ConfirmAddressNote, addressUnconfirmed } from './auth.tsx';

/** The link that asks to join with `code`; the code travels after the `#`, so it reaches no log. */
function joinLink(code: string): string {
  return `${window.location.origin}/join#${code}`;
}

/** What the server answers to every code alike: it says nothing about whether the code was right. */
function askedNote(): string {
  return t('If the code is right, the owners of its organization get your request. You hear from them when one of them answers; until then the request gives you no access.');
}

/** The organization's code and its link, for its owners to share or replace (TEAM-62). */
export function JoinCodeCard() {
  const code = useRemote(() => api.get<{ code: string }>('/api/org/join-code'), []);
  const [busy, run] = useBusy();
  const link = code.data ? joinLink(code.data.code) : '';

  function replace(): void {
    if (window.confirm(t('Make a new code? The old code and every link with it stop working. Requests already made stay.'))) {
      void run(async () => {
        await api.post('/api/org/join-code', {});
        await code.reload();
      }, t('New code made'));
    }
  }

  return (
    <SettingsCard
      title={t('Join code')}
      lead={t('Whoever has the code or the link asks to join this organization; an owner then accepts or declines. A request gives no access until one of you accepts it.')}
    >
      {code.data && (
        <div className="form">
          <div className="inline-form">
            <input className="input input-mono" readOnly aria-label={t('Link to join')} value={link} onFocus={(event) => event.target.select()} />
            <Button icon="copy" onClick={() => void copyText(link)}>
              {t('Copy link')}
            </Button>
          </div>
          <p className="muted">
            {t('Code')}: <code>{code.data.code}</code>
          </p>
          <div>
            <Button disabled={busy} onClick={replace}>
              {t('Make a new code')}
            </Button>
          </div>
        </div>
      )}
    </SettingsCard>
  );
}

type JoinRole = 'member' | 'owner';

/** Requests to join this organization, which any owner accepts, with the role they choose, or declines. */
export function JoinRequestsCard() {
  const { refresh } = useSession();
  // Another owner may answer, or somebody ask or withdraw, while the page is open.
  const requests = useRemote(
    () => api.get<JoinRequest[]>('/api/org/join-requests'),
    [],
    (event) => event.kind === 'org.join_requests',
  );
  // The role each request is accepted with: a member unless the owner chooses otherwise. Never the
  // link's: whoever has the code only asks.
  const [roles, setRoles] = useState<Record<number, JoinRole>>({});
  const [busy, run] = useBusy();

  function answer(request: JoinRequest, approve: boolean): void {
    void run(
      async () => {
        if (approve) {
          await api.post(`/api/org/join-requests/${request.id}/approve`, { role: roles[request.id] ?? 'member' });
        } else {
          await api.post(`/api/org/join-requests/${request.id}/reject`, {});
        }
        await requests.reload();

        if (approve) {
          // The person is one of the organization's people now.
          await refresh();
        }
      },
      approve ? t('{name} joined the organization', { name: request.name }) : t('Request declined'),
    );
  }

  return (
    <SettingsCard
      title={t('Requests to join')}
      lead={t('People who asked to join with the code. Accepting makes them a member, or an owner if you choose so; nothing else about them changes.')}
    >
      {requests.data?.length === 0 && <p className="muted">{t('Nobody is waiting.')}</p>}
      {requests.data && requests.data.length > 0 && (
        <table className="table table-plain people-table">
          <tbody>
            {requests.data.map((request) => (
              <tr key={request.id}>
                <td>
                  <strong>{request.name}</strong>
                  <br />
                  <span className="muted">
                    {request.email} · {timeAgo(request.createdAt)}
                  </span>
                </td>
                <td>
                  <Picker
                    label={t('Role for {name}', { name: request.name })}
                    value={roles[request.id] ?? 'member'}
                    disabled={busy}
                    options={[
                      { value: 'member', label: t('Member') },
                      { value: 'owner', label: t('Owner') },
                    ]}
                    onChange={(role: JoinRole) => setRoles({ ...roles, [request.id]: role })}
                  />
                </td>
                <td className="cell-actions">
                  <span className="person-actions">
                    <Button size="sm" variant="primary" disabled={busy} onClick={() => answer(request, true)}>
                      {t('Accept')}
                    </Button>
                    <Button size="sm" disabled={busy} onClick={() => answer(request, false)}>
                      {t('Decline')}
                    </Button>
                  </span>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </SettingsCard>
  );
}

/** On the profile: ask to join another organization with its code or link, and the requests still waiting. */
export function JoinAnotherCard() {
  const { user } = useSession();
  const requests = useRemote(() => api.get<OwnJoinRequest[]>('/api/me/join-requests'), []);
  const [code, setCode] = useState('');
  const [asked, setAsked] = useState(false);
  // While the instance sends mail, a member asks once their address is confirmed (TEAM-64).
  const [unconfirmed, setUnconfirmed] = useState(false);
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      try {
        await api.post('/api/org/join', { code });
      } catch (caught) {
        if (!addressUnconfirmed(caught)) {
          throw caught;
        }

        setUnconfirmed(true);
        return;
      }
      setUnconfirmed(false);
      setCode('');
      setAsked(true);
      await requests.reload();
    });
  }

  return (
    <SettingsCard title={t('Join another organization')} lead={t('Paste the code or the link an owner of the organization gave you. Your account, password and other organizations stay as they are.')}>
      <form className="inline-form" onSubmit={submit}>
        <input className="input input-mono" aria-label={t('Code or link')} placeholder={t('Code or link')} value={code} onChange={(event) => setCode(event.target.value)} />
        <Button type="submit" variant="primary" disabled={busy || !code.trim()}>
          {t('Ask to join')}
        </Button>
      </form>
      {asked && (
        <p className="note" role="status">
          {askedNote()}
        </p>
      )}
      {unconfirmed && <ConfirmAddressNote email={user.email} />}
      {requests.data && requests.data.length > 0 && (
        <table className="table table-plain">
          <tbody>
            {requests.data.map((request) => (
              <tr key={request.id}>
                <td>
                  <strong>{request.organization}</strong>
                  <br />
                  <span className="muted">{t('asked {when}, waiting for an owner', { when: timeAgo(request.createdAt) })}</span>
                </td>
                <td className="cell-actions">
                  <Button
                    size="sm"
                    disabled={busy}
                    onClick={() =>
                      void run(async () => {
                        await api.del(`/api/me/join-requests/${request.id}`);
                        await requests.reload();
                      }, t('Request withdrawn'))
                    }
                  >
                    {t('Withdraw')}
                  </Button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </SettingsCard>
  );
}
