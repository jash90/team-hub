import { useEffect, useState, type FormEvent, type ReactNode } from 'react';

import { ApiError, api, errorMessage } from '../api.ts';
import type { InvitationOffer } from '../bindings/InvitationOffer.ts';
import type { User } from '../bindings/User.ts';
import { Button, ErrorNote, Field, Skeleton, SkeletonForm, SkeletonGroup, SkeletonText, useBusy } from '../components/ui.tsx';
import { currentLanguage, setLanguage, t } from '../i18n/index.ts';
import { navigate } from '../router.tsx';

export function AuthFrame({ title, lead, children }: { title: string; lead: string; children?: ReactNode }) {
  return (
    <div className="auth">
      <div className="auth-card">
        <div className="auth-brand">
          <svg viewBox="0 0 32 32" width="36" height="36">
            <rect width="32" height="32" rx="8" fill="var(--accent)" />
            <path d="M9 16.5l4.5 4.5L23 11" fill="none" stroke="#fff" strokeWidth="3.2" strokeLinecap="round" strokeLinejoin="round" />
          </svg>
          <strong>TeamHub</strong>
        </div>
        <h1>{title}</h1>
        <p className="muted">{lead}</p>
        {children}
        <button type="button" className="link-button auth-language" onClick={() => setLanguage(currentLanguage() === 'pl' ? 'en' : 'pl')}>
          {currentLanguage() === 'pl' ? 'English' : 'Polski'}
        </button>
      </div>
    </div>
  );
}

export function SetupView({ onDone, tokenRequired }: { onDone: () => Promise<void>; tokenRequired: boolean }) {
  const [form, setForm] = useState({ name: '', email: '', password: '', demo: true, setupToken: '' });
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      // The example data is written in the language the form is read in.
      await api.post('/api/setup', form.demo ? { ...form, demoLanguage: currentLanguage() } : form);
      await onDone();
    });
  }

  return (
    <AuthFrame title={t('Set up TeamHub')} lead={t('Create the first account. It becomes the administrator of this instance.')}>
      <form className="form" onSubmit={submit}>
        <Field label={t('Your name')}>
          <input className="input" required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} autoComplete="name" />
        </Field>
        <Field label={t('E-mail')}>
          <input className="input" type="email" required value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} autoComplete="email" />
        </Field>
        <Field label={t('Password')} hint={t('At least 8 characters')}>
          <input className="input" type="password" required minLength={8} value={form.password} onChange={(event) => setForm({ ...form, password: event.target.value })} autoComplete="new-password" />
        </Field>
        {tokenRequired && (
          <Field label={t('Setup token')} hint={t('Whoever installed this instance set it as TEAM_HUB_SETUP_TOKEN. It is needed only this once.')}>
            <input className="input" type="password" required value={form.setupToken} onChange={(event) => setForm({ ...form, setupToken: event.target.value })} autoComplete="off" />
          </Field>
        )}
        <label className="check">
          <input type="checkbox" checked={form.demo} onChange={(event) => setForm({ ...form, demo: event.target.checked })} />
          <span>{t('Start with example projects, a team and a few weeks of history')}</span>
        </label>
        <Button variant="primary" type="submit" disabled={busy}>
          {busy ? t('Setting up…') : t('Create account')}
        </Button>
      </form>
    </AuthFrame>
  );
}

export function LoginView({ onDone, registrationOpen = false }: { onDone: () => Promise<void>; registrationOpen?: boolean }) {
  const [form, setForm] = useState({ email: '', password: '' });
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.post('/api/login', form);
      await onDone();
    });
  }

  return (
    <AuthFrame title={t('Sign in')} lead={t('Use the e-mail address and password of your account.')}>
      <form className="form" onSubmit={submit}>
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
      {registrationOpen && (
        <p className="auth-switch muted">
          {t('No account yet?')}{' '}
          <button type="button" className="link-button" onClick={() => navigate('/register')}>
            {t('Create one')}
          </button>
        </p>
      )}
    </AuthFrame>
  );
}

/**
 * Anybody creates an account of their own here, in no organization yet (TEAM-64). Where the
 * instance sends mail, nobody is signed in: the page says a mail is on its way, whether the
 * address had an account already or not, and the person signs in to confirm it. Otherwise the
 * account is signed in straight away.
 */
export function RegisterView({ onDone }: { onDone: () => Promise<void> }) {
  const [form, setForm] = useState({ name: '', email: '', password: '' });
  const [mailedTo, setMailedTo] = useState<string | null>(null);
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      const answer = await api.post<{ confirmationSent?: boolean }>('/api/register', { ...form, language: currentLanguage() });

      if (answer.confirmationSent) {
        setMailedTo(form.email.trim());
        setForm({ ...form, password: '' });

        return;
      }

      await onDone();
    });
  }

  if (mailedTo) {
    return (
      <AuthFrame
        title={t('Check your mail')}
        lead={t('We sent a message to {email}. Open the link in it and sign in there to confirm the address.', { email: mailedTo })}
      >
        <button type="button" className="link-button" onClick={() => navigate('/login')}>
          {t('Sign in')}
        </button>
      </AuthFrame>
    );
  }

  return (
    <AuthFrame title={t('Create an account')} lead={t('From then on you sign in with this e-mail address and password.')}>
      <form className="form" onSubmit={submit}>
        <Field label={t('Your name')}>
          <input className="input" autoFocus required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} autoComplete="name" />
        </Field>
        <Field label={t('E-mail')}>
          <input className="input" type="email" required value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} autoComplete="email" />
        </Field>
        <Field label={t('Password')} hint={t('At least 8 characters')}>
          <input className="input" type="password" required minLength={8} value={form.password} onChange={(event) => setForm({ ...form, password: event.target.value })} autoComplete="new-password" />
        </Field>
        <Button variant="primary" type="submit" disabled={busy}>
          {busy ? t('Creating the account…') : t('Create account')}
        </Button>
      </form>
      <p className="auth-switch muted">
        {t('Already have an account?')}{' '}
        <button type="button" className="link-button" onClick={() => navigate('/login')}>
          {t('Sign in')}
        </button>
      </p>
    </AuthFrame>
  );
}

/** Opened from the link of an invitation, which carries its token after the `#`. */
export function InviteView({ signedIn, onSignedIn }: { signedIn: User | null; onSignedIn: () => Promise<void> }) {
  const [token] = useState(() => window.location.hash.slice(1));
  const [offer, setOffer] = useState<InvitationOffer | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [password, setPassword] = useState('');
  const [busy, run] = useBusy();

  // Asked again once somebody signs in on this page: the invitation is then theirs to accept.
  useEffect(() => {
    // The offer asked for before the sign-in was for nobody's session; it is not shown meanwhile.
    setOffer(null);
    api
      .post<InvitationOffer>('/api/invitations/offer', { token })
      .then(setOffer)
      .catch((caught) => setFailure(errorMessage(caught)));
  }, [token, signedIn?.id]);

  function signIn(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.post('/api/login', { email: offer?.email ?? '', password });
      setPassword('');
      // The page stays here, with the session's token, and the offer is asked for again.
      await onSignedIn();
    });
  }

  function submit(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.post('/api/invitations/accept', { token, password });
      // Everything on the page belonged to whoever was signed in before.
      window.location.replace('/');
    });
  }

  if (failure) {
    return (
      <AuthFrame title={t('Invitation')} lead={t('It cannot be used.')}>
        <ErrorNote message={failure} />
        <a href="/">{t('Go to TeamHub')}</a>
      </AuthFrame>
    );
  }

  // The invitation is on its way: the card it will be shown in, with its heading and a field.
  if (!offer) {
    return (
      <div className="auth">
        <SkeletonGroup className="auth-card">
          <Skeleton width={140} height={28} />
          <Skeleton width="60%" height={22} />
          <SkeletonText lines={2} />
          <SkeletonForm fields={1} />
        </SkeletonGroup>
      </div>
    );
  }

  const reset = offer.kind === 'password';
  const organization = offer.organization ?? '';

  // An account that can sign in already accepts with its own session: the password stays as it
  // is, and nothing else about the account changes.
  if (!reset && !offer.needsPassword) {
    return (
      <AuthFrame title={t('Hello, {name}', { name: offer.name })} lead={t('{organization} invites you to join it on TeamHub.', { organization })}>
        {offer.yours ? (
          <Button
            variant="primary"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                await api.post('/api/invitations/accept', { token });
                // The session acts in the organization it joined from now on.
                window.location.replace('/');
              })
            }
          >
            {t('Join {organization}', { organization })}
          </Button>
        ) : (
          <>
            <p className="note">
              {signedIn
                ? t('You are signed in as {name}. This invitation is for the account with {email}: sign in with it to accept.', { name: signedIn.name, email: offer.email })
                : t('Sign in with {email} to accept. Your password stays as it is.', { email: offer.email })}
            </p>
            {!signedIn && (
              <form className="form" onSubmit={signIn}>
                <Field label={t('E-mail')}>
                  <input className="input" type="email" readOnly value={offer.email} autoComplete="username" />
                </Field>
                <Field label={t('Password')}>
                  <input className="input" type="password" autoFocus required value={password} onChange={(event) => setPassword(event.target.value)} autoComplete="current-password" />
                </Field>
                <Button variant="primary" type="submit" disabled={busy}>
                  {t('Sign in')}
                </Button>
              </form>
            )}
          </>
        )}
      </AuthFrame>
    );
  }

  return (
    <AuthFrame
      title={t('Hello, {name}', { name: offer.name })}
      lead={
        reset
          ? t('Set a new password for your account. You will be signed out everywhere else, and your API tokens stop working: runners and the desktop app need connecting again.')
          : organization
            ? t('{organization} invites you. Set a password for your account; from then on you sign in with it and this address.', { organization })
            : t('Set a password for your account; from then on you sign in with it and this address.')
      }
    >
      {signedIn && <p className="note">{t('You are signed in as {name}. Setting the password signs you in to the invited account instead.', { name: signedIn.name })}</p>}
      <form className="form" onSubmit={submit}>
        <Field label={t('E-mail')}>
          <input className="input" type="email" readOnly value={offer.email} autoComplete="username" />
        </Field>
        <Field label={t('Password')} hint={t('At least 8 characters')}>
          <input className="input" type="password" autoFocus required minLength={8} value={password} onChange={(event) => setPassword(event.target.value)} autoComplete="new-password" />
        </Field>
        <Button variant="primary" type="submit" disabled={busy}>
          {reset ? t('Set a new password') : t('Set a password and come in')}
        </Button>
      </form>
    </AuthFrame>
  );
}

/** Whether asking to join was refused until the caller's address is confirmed (TEAM-64). */
export function addressUnconfirmed(caught: unknown): boolean {
  return caught instanceof ApiError && caught.code === 'address_unconfirmed';
}

/**
 * Shown where asking to join was refused because the address is not confirmed yet, while the
 * instance sends mail: the link that confirms it, mailed when the person asks for it.
 */
export function ConfirmAddressNote({ email }: { email: string }) {
  const [busy, run] = useBusy();

  function send(): void {
    void run(async () => {
      await api.post('/api/me/confirm-address', { language: currentLanguage() });
    }, t('A new link is on its way to {email}', { email }));
  }

  return (
    <div className="note" role="status">
      <p>{t('Confirm your e-mail address before you ask to join: open the link we mail to {email}, then ask again.', { email })}</p>
      <button type="button" className="link-button" disabled={busy} onClick={send}>
        {t('Mail me the link')}
      </button>
    </div>
  );
}

/**
 * Opened from the link to join an organization, which carries its code after the `#` (TEAM-62).
 * Asking needs an account: whoever is signed out signs in here first, and stays on the page.
 * Nothing is asked until the person says so, and the answer is the same whatever the code is.
 */
export function JoinView({ signedIn, onSignedIn }: { signedIn: User | null; onSignedIn: () => Promise<void> }) {
  const [code] = useState(() => window.location.hash.slice(1).trim());
  const [form, setForm] = useState({ email: '', password: '' });
  const [asked, setAsked] = useState(false);
  const [unconfirmed, setUnconfirmed] = useState(false);
  const [busy, run] = useBusy();

  function signIn(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.post('/api/login', form);
      setForm({ ...form, password: '' });
      // The page stays here, now with a session to ask with.
      await onSignedIn();
    });
  }

  if (!code) {
    return (
      <AuthFrame title={t('Join an organization')} lead={t('This link has no code. Ask an owner of the organization for the link again.')}>
        <a href="/">{t('Go to TeamHub')}</a>
      </AuthFrame>
    );
  }

  if (!signedIn) {
    return (
      <AuthFrame title={t('Join an organization')} lead={t('Sign in to ask to join. An owner of the organization then accepts or declines your request.')}>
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

  if (asked) {
    return (
      <AuthFrame
        title={t('Join an organization')}
        lead={t('If the code is right, the owners of its organization get your request. You hear from them when one of them answers; until then the request gives you no access.')}
      >
        <a href="/settings/profile">{t('See your requests')}</a>
      </AuthFrame>
    );
  }

  return (
    <AuthFrame
      title={t('Join an organization')}
      lead={t('You are signed in as {name}. Ask to join the organization of this link? Its owners see your name and e-mail address.', { name: signedIn.name })}
    >
      <Button
        variant="primary"
        disabled={busy}
        onClick={() =>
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
            setAsked(true);
          })
        }
      >
        {t('Ask to join')}
      </Button>
      {unconfirmed && <ConfirmAddressNote email={signedIn.email} />}
      <a href="/">{t('Go to TeamHub')}</a>
    </AuthFrame>
  );
}
