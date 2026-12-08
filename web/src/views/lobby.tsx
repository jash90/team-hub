import { useEffect, useRef, useState, type FormEvent } from 'react';

import { api, errorMessage } from '../api.ts';
import type { Lobby } from '../bindings/Lobby.ts';
import type { User } from '../bindings/User.ts';
import { Button, ErrorNote, Field, useBusy } from '../components/ui.tsx';
import { currentLanguage, t } from '../i18n/index.ts';
import { AuthFrame } from './auth.tsx';

/** How often a page waiting on a request to join asks whether an owner has answered. */
const WAITING_POLL_MS = 30_000;

/**
 * What an account that belongs to no organization yet sees (TEAM-64): founding one, asking to
 * join one with its code, its requests still waiting, and signing out. Nothing of any
 * organization is shown until it is in one; once an owner lets it in, the next load opens the
 * application there.
 */
export function LobbyView({ lobby, onChange }: { lobby: Lobby; onChange: () => Promise<void> }) {
  const [name, setName] = useState('');
  const [code, setCode] = useState('');
  const [asked, setAsked] = useState(false);
  // A mistyped address gets no link: the newcomer types the right one here, with their password.
  const [address, setAddress] = useState<{ email: string; currentPassword: string } | null>(null);
  const [busy, run] = useBusy();
  const waiting = lobby.joinRequests.length > 0;

  // An owner's answer moves this session into the organization; the page finds out on its own.
  useEffect(() => {
    if (!waiting) {
      return undefined;
    }

    const timer = window.setInterval(() => void onChange().catch(() => undefined), WAITING_POLL_MS);

    return () => window.clearInterval(timer);
  }, [waiting, onChange]);

  function foundOrganization(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.post('/api/orgs', { name });
      // The session acts in the new organization now, under a new token.
      window.location.replace('/');
    });
  }

  function askToJoin(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.post('/api/org/join', { code });
      setCode('');
      setAsked(true);
      await onChange();
    });
  }

  function sendLinkAgain(): void {
    void run(async () => {
      await api.post('/api/me/confirm-address', { language: currentLanguage() });
    }, t('A new link is on its way to {email}', { email: lobby.user.email }));
  }

  function changeAddress(event: FormEvent): void {
    event.preventDefault();

    if (!address) {
      return;
    }

    void run(async () => {
      await api.patch('/api/me', address);
      setAddress(null);
      await onChange();
      await api.post('/api/me/confirm-address', { language: currentLanguage() });
    }, t('A new link is on its way to {email}', { email: address.email }));
  }

  function signOut(): void {
    void run(async () => {
      await api.post('/api/logout');
      window.location.replace('/login');
    });
  }

  return (
    <AuthFrame
      title={t('Welcome, {name}', { name: lobby.user.name })}
      lead={t('Your account does not belong to any organization yet. Found one of your own, or ask to join one with the code or link its owners gave you.')}
    >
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
            <form className="form" onSubmit={changeAddress}>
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
              <Button type="submit" disabled={busy}>
                {t('Change the address and send the link')}
              </Button>
            </form>
          )}
        </div>
      )}
      {lobby.canFound && (
        <form className="form" onSubmit={foundOrganization}>
          <Field label={t('Found an organization')} hint={t('You become its owner. It starts empty.')}>
            <input className="input" required maxLength={80} value={name} onChange={(event) => setName(event.target.value)} placeholder={t('Organization name')} />
          </Field>
          <Button variant="primary" type="submit" disabled={busy || lobby.needsConfirmation}>
            {t('Found an organization')}
          </Button>
        </form>
      )}
      <form className="form" onSubmit={askToJoin}>
        <Field label={t('Join with a code')} hint={t('Paste the code or the whole link. An owner of the organization then accepts or declines your request.')}>
          <input className="input" required value={code} onChange={(event) => setCode(event.target.value)} autoComplete="off" />
        </Field>
        <Button type="submit" disabled={busy || lobby.needsConfirmation}>
          {t('Ask to join')}
        </Button>
      </form>
      {asked && (
        <p className="note">
          {t('If the code is right, the owners of its organization get your request. You hear from them when one of them answers; until then the request gives you no access.')}
        </p>
      )}
      {waiting && (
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
      <p className="auth-switch muted">
        <button type="button" className="link-button" disabled={busy} onClick={signOut}>
          {t('Sign out')}
        </button>
      </p>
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
      .post('/api/confirm-address', { token })
      .then(() => setState('done'))
      .catch((caught) => setState(errorMessage(caught)));
  }, [token, signedIn]);

  function signIn(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.post('/api/login', form);
      setForm({ ...form, password: '' });
      await onSignedIn();
    });
  }

  if (!signedIn) {
    return (
      <AuthFrame title={t('Confirm your address')} lead={t('Sign in to confirm your address.')}>
        <form className="form" onSubmit={signIn}>
          <Field label={t('E-mail')}>
            <input className="input" type="email" required value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} autoComplete="username" />
          </Field>
          <Field label={t('Password')}>
            <input className="input" type="password" required value={form.password} onChange={(event) => setForm({ ...form, password: event.target.value })} autoComplete="current-password" />
          </Field>
          <Button variant="primary" type="submit" disabled={busy}>
            {t('Sign in')}
          </Button>
        </form>
      </AuthFrame>
    );
  }

  if (state === 'working') {
    return <AuthFrame title={t('Confirming your address…')} lead="" />;
  }

  if (state === 'done') {
    return (
      <AuthFrame title={t('Your address is confirmed')} lead={t('You can found an organization or ask to join one now.')}>
        <a href="/">{t('Go to TeamHub')}</a>
      </AuthFrame>
    );
  }

  return (
    <AuthFrame title={t('Confirm your address')} lead={t('It cannot be used.')}>
      <ErrorNote message={state} />
      <a href="/">{t('Go to TeamHub')}</a>
    </AuthFrame>
  );
}
