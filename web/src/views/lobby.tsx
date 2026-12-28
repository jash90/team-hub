import { useEffect, useRef, useState } from 'react';

import { api, errorMessage } from '../api.ts';
import type { Lobby } from '../bindings/Lobby.ts';
import type { User } from '../bindings/User.ts';
import { DeleteAccountDialog } from '../components/delete-account.tsx';
import { Button, ErrorNote, Field, useBusy } from '../components/ui.tsx';
import { currentLanguage, formatSize, t } from '../i18n/index.ts';
import { lobbyScreen } from '../signup.ts';
import { AuthForm, AuthFrame, ForgotLink } from './auth.tsx';
import { CompanyDoors, OwnAccount, OwnInvitations } from './own-account.tsx';

/** How often a page waiting on a request to join asks whether an owner has answered. */
const WAITING_POLL_MS = 30_000;

/**
 * What an account that belongs to no organization yet sees (TEAM-64), by `lobbyScreen`: founding
 * one or asking to join one with its code; or, while its requests wait, the organizations it
 * asked, with withdrawing each and founding its own instead; or, when it registered through a
 * link to join, that the request goes out once its address is confirmed. Nothing of any
 * organization is shown until it is in one; once an owner lets it in, the next load opens the
 * application there.
 *
 * Somebody who is in an organization, and whose password did not open it when they signed in (TEAM-220), finds the
 * same here beside their own account; `onCompany` leads to the company's page.
 */
export function LobbyView({ lobby, onChange, onCompany }: { lobby: Lobby; onChange: () => Promise<void>; onCompany: () => void }) {
  const [name, setName] = useState('');
  const [code, setCode] = useState('');
  const [asked, setAsked] = useState(false);
  // While requests wait, founding and asking another are a click away rather than on the page.
  const [founding, setFounding] = useState(false);
  const [joining, setJoining] = useState(false);
  // A mistyped address gets no link: the newcomer types the right one here, with their password.
  const [address, setAddress] = useState<{ email: string; currentPassword: string } | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [busy, run] = useBusy();
  const screen = lobbyScreen(lobby);
  const waiting = screen === 'waiting';
  const own = lobby.companyOnly.length > 0 || lobby.opens !== undefined;

  // An owner's answer moves this session into the organization; the page finds out on its own.
  useEffect(() => {
    if (!waiting) {
      return undefined;
    }

    const timer = window.setInterval(() => void onChange().catch(() => undefined), WAITING_POLL_MS);

    return () => window.clearInterval(timer);
  }, [waiting, onChange]);

  async function foundOrganization(): Promise<void> {
    // Founded instead of waiting: the requests that wait are withdrawn with it.
    await api.post('/api/orgs', { name, withdrawRequests: waiting });
    // The session acts in the new organization now, under a new token.
    window.location.replace('/');
  }

  async function askToJoin(): Promise<void> {
    await api.post('/api/org/join', { code });
    setCode('');
    setAsked(true);
    setJoining(false);
    await onChange();
  }

  function sendLinkAgain(): void {
    void run(async () => {
      await api.post('/api/me/confirm-address', { language: currentLanguage() });
    }, t('A new link is on its way to {email}', { email: lobby.user.email }));
  }

  async function changeAddress(): Promise<void> {
    await api.patch('/api/me', address);
    setAddress(null);
    await onChange();
    await api.post('/api/me/confirm-address', { language: currentLanguage() });
  }

  function signOut(): void {
    void run(async () => {
      await api.post('/api/logout');
      window.location.replace('/login');
    });
  }

  const lead = {
    waiting: t('An owner of the organization answers your request. Until then it gives you no access; once you are let in, this page opens the organization.'),
    pending: t('You asked to join an organization when you signed up. Once your e-mail address is confirmed, the request goes to its owners by itself.'),
    choose: lobby.canFound
      ? t('Your account does not belong to any organization yet. Found one of your own, or ask to join one with the code or link its owners gave you.')
      : t('Your account does not belong to any organization yet. Ask to join one with the code or link its owners gave you.'),
  }[screen];

  const companies = lobby.companyOnly.map(({ name }) => name).join(', ');
  const ownLead = companies
    ? t('This is your own account, and nothing of {organization} is in it: members get in there only with a company account.', { organization: companies })
    : t('This is your own account.');

  const start = waiting ? t('You become its owner, and your requests that wait are withdrawn. It starts empty.') : t('You become its owner. It starts empty.');
  const room = lobby.orgQuotaBytes === undefined ? '' : ` ${t('It has {size} of room for files.', { size: formatSize(lobby.orgQuotaBytes, 2) })}`;

  const foundForm = (
    <AuthForm
      run={run}
      onSubmit={foundOrganization}
      button={
        <Button variant="primary" type="submit" disabled={busy || lobby.needsConfirmation}>
          {t('Found an organization')}
        </Button>
      }
    >
      <Field label={t('Found an organization')} hint={start + room}>
        <input className="input" required maxLength={80} value={name} onChange={(event) => setName(event.target.value)} placeholder={t('Organization name')} />
      </Field>
    </AuthForm>
  );

  const joinForm = (
    <AuthForm
      run={run}
      onSubmit={askToJoin}
      button={
        <Button type="submit" disabled={busy || lobby.needsConfirmation}>
          {t('Ask to join')}
        </Button>
      }
    >
      <Field label={t('Join with a code or link')} hint={t('Paste the code or the whole link. An owner of the organization then accepts or declines your request.')}>
        <input className="input" required value={code} onChange={(event) => setCode(event.target.value)} autoComplete="off" />
      </Field>
    </AuthForm>
  );

  return (
    <AuthFrame title={own ? t('Your account') : waiting ? t('Waiting for an answer') : t('Welcome, {name}', { name: lobby.user.name })} lead={own ? ownLead : lead}>
      <CompanyDoors lobby={lobby} busy={busy} run={run} onCompany={onCompany} />
      <OwnInvitations lobby={lobby} busy={busy} run={run} onChange={onChange} />
      {lobby.needsConfirmation && (
        <div className="note">
          <p>{t('Confirm your e-mail address first: open the link we mailed to {email}.', { email: lobby.user.email })}</p>
          <button type="button" className="link-button" disabled={busy} onClick={sendLinkAgain}>
            {t('Send the link again')}
          </button>{' '}
          <button type="button" className="link-button" disabled={busy} onClick={() => setAddress(address ? null : { email: lobby.user.email, currentPassword: '' })}>
            {t('Change the address')}
          </button>
          {address && (
            <AuthForm
              run={run}
              onSubmit={changeAddress}
              done={t('A new link is on its way to {email}', { email: address.email })}
              button={
                <Button type="submit" disabled={busy}>
                  {t('Change the address and send the link')}
                </Button>
              }
            >
              <Field label={t('E-mail')}>
                <input className="input" type="email" required value={address.email} onChange={(event) => setAddress({ ...address, email: event.target.value })} autoComplete="email" />
              </Field>
              <Field label={t('Current password')}>
                <input
                  className="input"
                  type="password"
                  required
                  value={address.currentPassword}
                  onChange={(event) => setAddress({ ...address, currentPassword: event.target.value })}
                  autoComplete="current-password"
                />
              </Field>
            </AuthForm>
          )}
        </div>
      )}
      {screen === 'choose' && (
        <>
          {lobby.canFound && foundForm}
          {joinForm}
        </>
      )}
      {asked && (
        <p className="note">
          {t('If the code is right, the owners of its organization get your request. You hear from them when one of them answers; until then the request gives you no access.')}
        </p>
      )}
      {waiting && (
        <>
          <div className="form">
            <strong>{t('Your requests to join')}</strong>
            {lobby.joinRequests.map((request) => (
              <div key={request.id} className="row">
                <span>{request.organization}</span>{' '}
                <button
                  type="button"
                  className="link-button"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      await api.del(`/api/me/join-requests/${request.id}`);
                      await onChange();
                    })
                  }
                >
                  {t('Withdraw')}
                </button>
              </div>
            ))}
          </div>
          <p className="auth-switch muted">
            {lobby.canFound && (
              <>
                <button type="button" className="link-button" disabled={busy} onClick={() => setFounding(!founding)}>
                  {t('Found my own instead')}
                </button>{' '}
              </>
            )}
            <button type="button" className="link-button" disabled={busy} onClick={() => setJoining(!joining)}>
              {t('Ask to join another')}
            </button>
          </p>
          {founding && lobby.canFound && foundForm}
          {joining && joinForm}
        </>
      )}
      {lobby.declinedRequests.length > 0 && (
        <div className="form">
          <strong>{t('Declined requests')}</strong>
          {lobby.declinedRequests.map((request) => (
            <div key={request.id} className="row">
              {t('{organization} declined your request to join.', { organization: request.organization })}
            </div>
          ))}
        </div>
      )}
      {own && <OwnAccount user={lobby.user} busy={busy} run={run} onChange={onChange} />}
      <p className="auth-switch muted">
        <button type="button" className="link-button" disabled={busy} onClick={signOut}>
          {t('Sign out')}
        </button>
      </p>
      <p className="auth-switch muted">
        <button type="button" className="link-button" disabled={busy} onClick={() => setDeleting(true)}>
          {t('Delete account')}
        </button>
      </p>
      {deleting && <DeleteAccountDialog onClose={() => setDeleting(false)} />}
    </AuthFrame>
  );
}

/**
 * Opened from the link that confirms an address, which carries its token after the `#`. The link
 * confirms the address of the account it was made for, signed in: whoever is signed out signs in
 * here first, and stays on the page.
 */
export function ConfirmView({ signedIn, onSignedIn }: { signedIn: User | null; onSignedIn: () => Promise<void> }) {
  const [token] = useState(() => window.location.hash.slice(1).trim());
  const [state, setState] = useState<string>('working');
  const [form, setForm] = useState({ email: '', password: '' });
  const [busy, run] = useBusy();
  // A link works once: the request goes once, even where effects run twice.
  const sent = useRef(false);

  useEffect(() => {
    if (!signedIn || sent.current) {
      return;
    }

    sent.current = true;
    api
      .post<{ joinAsked?: boolean }>('/api/confirm-address', { token })
      .then((answer) => setState(answer.joinAsked ? 'asked' : 'done'))
      .catch((caught) => setState(errorMessage(caught)));
  }, [token, signedIn]);

  async function signIn(): Promise<void> {
    await api.post('/api/login', form);
    setForm({ ...form, password: '' });
    await onSignedIn();
  }

  if (!signedIn) {
    return (
      <AuthFrame title={t('Confirm your address')} lead={t('Sign in to confirm your address.')}>
        <AuthForm
          run={run}
          onSubmit={signIn}
          button={
            <Button variant="primary" type="submit" disabled={busy}>
              {t('Sign in')}
            </Button>
          }
        >
          <Field label={t('E-mail')}>
            <input className="input" type="email" required value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} autoComplete="username" />
          </Field>
          <Field label={t('Password')}>
            <input className="input" type="password" required value={form.password} onChange={(event) => setForm({ ...form, password: event.target.value })} autoComplete="current-password" />
          </Field>
        </AuthForm>
        <ForgotLink />
      </AuthFrame>
    );
  }

  if (state === 'working') {
    return <AuthFrame title={t('Confirming your address…')} lead="" />;
  }

  if (state === 'done' || state === 'asked') {
    return <ConfirmedNote asked={state === 'asked'} />;
  }

  return (
    <AuthFrame title={t('Confirm your address')} lead={t('It cannot be used.')}>
      <ErrorNote message={state} />
      <a href="/">{t('Go to TeamHub')}</a>
    </AuthFrame>
  );
}

/**
 * What the page says once an address is confirmed. `asked`: the account registered with a code
 * to join (typed, or out of a link), and its request went out with the confirmation; whether the code was anybody's, the
 * lobby shows.
 */
export function ConfirmedNote({ asked }: { asked: boolean }) {
  return (
    <AuthFrame
      title={t('Your address is confirmed')}
      lead={
        asked
          ? t('If the code you signed up with is right, the owners of its organization now have your request to join. You hear from them when one of them answers; until then the request gives you no access.')
          : t('You can found an organization or ask to join one now.')
      }
    >
      <a href="/">{t('Go to TeamHub')}</a>
    </AuthFrame>
  );
}
