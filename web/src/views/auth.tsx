import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';

import { ApiError, api, errorMessage } from '../api.ts';
import type { InvitationOffer } from '../bindings/InvitationOffer.ts';
import type { User } from '../bindings/User.ts';
import { AcceptTerms, LegalLinks } from '../components/legal.tsx';
import { Button, ErrorNote, Field, Skeleton, SkeletonForm, SkeletonGroup, SkeletonText, toast, useBusy, type attempt } from '../components/ui.tsx';
import { hereRunner } from '../desktop.ts';
import { currentLanguage, setLanguage, t } from '../i18n/index.ts';
import { navigate } from '../router.tsx';
import { invitationStep, registration, signedOutJoin, signUpStep, type Intent } from '../signup.ts';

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
        <LegalLinks />
      </div>
    </div>
  );
}

/** A form of the pages outside the application. What went wrong stays above its button until the next try, where a toast is gone in seconds. */
export function AuthForm({
  run,
  onSubmit,
  done,
  button,
  children,
}: {
  /** The page's own `run` of `useBusy`. */
  run: typeof attempt;
  onSubmit: () => Promise<void>;
  done?: string;
  button: ReactNode;
  children: ReactNode;
}) {
  const form = useRef<HTMLFormElement>(null);
  const [failure, setFailure] = useState<string | null>(null);

  function submit(event: FormEvent): void {
    event.preventDefault();
    setFailure(null);
    // A form that closed halfway through has no place for it any more.
    void run(onSubmit, done, (message) => (form.current ? setFailure(message) : toast(message, 'error')));
  }

  return (
    <form className="form" onSubmit={submit} ref={form}>
      {children}
      {failure && <ErrorNote message={failure} />}
      {button}
    </form>
  );
}

/** What whoever runs the server sees to before strangers come in. */
const OPEN_INSTANCE_GUIDE = 'https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md#an-instance-open-to-strangers';

/**
 * Whom the instance is for, asked once with nothing chosen beforehand (TEAM-187). The server keeps the
 * answer as the registration of Settings → Limits, and as nothing else. What a visitor sees follows
 * registration too, unless `landingShown` says that the server's environment has decided it.
 */
export function Audience({ open, landingShown, onChange }: { open: boolean | null; landingShown?: boolean; onChange: (open: boolean) => void }) {
  const answers = [
    { value: false, name: t('For my company'), people: t('People come in by invitation.') },
    { value: true, name: t('Open to others'), people: t('Anybody may register and found an organization of their own.') },
  ];

  return (
    <div className="template-choices" role="radiogroup" aria-labelledby="audience">
      <span id="audience" className="field-label">
        {t('Who is this instance for?')}
      </span>
      {answers.map(({ value, name, people }) => (
        <label key={name} className="template-choice">
          <input type="radio" name="audience" required checked={open === value} onChange={() => onChange(value)} />
          <span>
            <strong>{name}</strong>
            <span className="muted">
              {people} {(landingShown ?? value) ? t('A visitor sees the page about TeamHub.') : t('A visitor sees the sign-in page.')}
            </span>
          </span>
        </label>
      ))}
      <span className="field-hint">{t('You can change this later in Settings → Limits.')}</span>
      {open && (
        <p>
          {t('Registration opens as soon as you finish here. Before you share this address, set up mail in Settings → E-mail, so that people confirm their e-mail addresses, and have your terms, privacy policy and contact in place.')}{' '}
          <a href={OPEN_INSTANCE_GUIDE} target="_blank" rel="noreferrer">
            {t('What an open instance needs')}
          </a>
        </p>
      )}
    </div>
  );
}

export function SetupView({ onDone, tokenRequired, landingShown }: { onDone: () => Promise<void>; tokenRequired: boolean; landingShown?: boolean }) {
  const [form, setForm] = useState({ name: '', email: '', password: '', organization: '', openToOthers: null as boolean | null, demo: true, setupToken: '' });
  const [busy, run] = useBusy();

  async function submit(): Promise<void> {
    // The example data is written in the language the form is read in.
    await api.post('/api/setup', form.demo ? { ...form, demoLanguage: currentLanguage() } : form);
    await onDone();
  }

  return (
    <AuthFrame title={t('Set up TeamHub')} lead={t('Create the first account. It becomes the administrator of this instance.')}>
      <AuthForm
        run={run}
        onSubmit={submit}
        button={
          <Button variant="primary" type="submit" disabled={busy}>
            {busy ? t('Setting up…') : t('Create account')}
          </Button>
        }
      >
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
        <Field label={t('Organization name')} hint={t('Your company or team. You can change it later in Settings → Organization.')}>
          <input className="input" required maxLength={80} value={form.organization} onChange={(event) => setForm({ ...form, organization: event.target.value })} autoComplete="organization" />
        </Field>
        <Audience open={form.openToOthers} landingShown={landingShown} onChange={(openToOthers) => setForm({ ...form, openToOthers })} />
        <label className="check">
          <input type="checkbox" checked={form.demo} onChange={(event) => setForm({ ...form, demo: event.target.checked })} />
          <span>{t('Start with example projects, a team and a few weeks of history')}</span>
        </label>
      </AuthForm>
    </AuthFrame>
  );
}

/** Under each form that signs somebody in: the way to a new password. */
export function ForgotLink() {
  return (
    <p className="auth-switch muted">
      <button type="button" className="link-button" onClick={() => navigate('/forgot')}>
        {t('Forgot your password?')}
      </button>
    </p>
  );
}

/**
 * Whoever cannot sign in asks for a new password with the address of their account (TEAM-171). The
 * page says the same whether the address has an account or not; what holds for it is in the mail.
 * Where the instance sends no mail, the page names the command that prints a link for whoever runs
 * the server. It opens for anybody: somebody signed in may not remember their password either.
 */
export function ForgotView({ mailReady }: { mailReady: boolean }) {
  const [email, setEmail] = useState('');
  const [mailedTo, setMailedTo] = useState<string | null>(null);
  const [busy, run] = useBusy();

  async function submit(): Promise<void> {
    await api.post('/api/password-reset', { email, language: currentLanguage() });
    setMailedTo(email.trim());
  }

  // Loads the page anew: whoever is signed in goes on to the start page from there.
  const signIn = (
    <p className="auth-switch">
      <a className="link-button" href="/login">
        {t('Sign in')}
      </a>
    </p>
  );

  if (!mailReady) {
    return (
      <AuthFrame title={t('Set a new password')} lead={t('This TeamHub sends no e-mail, so it cannot mail you a link.')}>
        <p>{t('Ask whoever runs the server to run this command with the address of your account. It prints a link that sets a new password, works for 7 days and once:')}</p>
        <code className="code-block">team-hub reset-password &lt;e-mail&gt;</code>
        {signIn}
      </AuthFrame>
    );
  }

  if (mailedTo) {
    return (
      <AuthFrame
        title={t('Check your mail')}
        lead={t('If there is an account with the address {email}, a message is on its way to it. The link that sets a new password works for 24 hours and once.', { email: mailedTo })}
      >
        <p className="note">
          {t('Nothing came? Look in the spam folder and check the address. One address gets only a few of these messages an hour; the link in the last one keeps working.')}
        </p>
        <button type="button" className="link-button" onClick={() => setMailedTo(null)}>
          {t('Ask again')}
        </button>
        {signIn}
      </AuthFrame>
    );
  }

  return (
    <AuthFrame title={t('Set a new password')} lead={t('Type the e-mail address of your account. We mail you a link that sets a new password.')}>
      <AuthForm
        run={run}
        onSubmit={submit}
        button={
          <Button variant="primary" type="submit" disabled={busy}>
            {t('Mail me the link')}
          </Button>
        }
      >
        <Field label={t('E-mail')}>
          <input className="input" type="email" autoFocus required value={email} onChange={(event) => setEmail(event.target.value)} autoComplete="username" />
        </Field>
      </AuthForm>
      {signIn}
    </AuthFrame>
  );
}

/**
 * Inside the desktop app, in place of the way to an organization's identity provider (TEAM-220). The provider's page
 * would open in the browser, and whoever signs in there is signed in there: the app's window does not learn of it. The
 * app hands a new window of `/login` to the browser (`stage.rs`), except up to 0.8.0, which shows it in place of this page.
 */
export function BrowserOnlyNote() {
  return (
    <p className="note">
      <span>
        {t('You can sign in with a company account only in your browser, not in this window. Your threads in the app work without it. TeamHub in the browser:')}{' '}
        <a href="/login" target="_blank" rel="noreferrer">
          {window.location.origin}
        </a>
      </span>
    </p>
  );
}

/** `onCompany`: to the page for signing in through one's organization, where some organization has that. */
export function LoginView({ onDone, registrationOpen = false, onCompany }: { onDone: () => Promise<void>; registrationOpen?: boolean; onCompany?: () => void }) {
  const [form, setForm] = useState({ email: '', password: '' });
  const [busy, run] = useBusy();

  async function submit(): Promise<void> {
    await api.post('/api/login', form);
    await onDone();
  }

  return (
    <AuthFrame title={t('Sign in')} lead={t('Use the e-mail address and password of your account.')}>
      <AuthForm
        run={run}
        onSubmit={submit}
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
      {onCompany && (hereRunner() ? <BrowserOnlyNote /> : <Button onClick={onCompany}>{t('Sign in with your company')}</Button>)}
      <ForgotLink />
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
 * Anybody creates an account of their own here, in no organization yet (TEAM-64). The page first
 * asks how the person means to get into one: found their own, or join one with a code or link,
 * which then goes along (`registration`) and is asked with once the account may ask. Opened from
 * a link to join (`code`), it asks nothing and the code comes from the link.
 *
 * Where the instance sends mail, nobody is signed in: the page says a mail is on its way, whether
 * the address had an account already or not, and the person signs in to confirm it. Otherwise the
 * account is signed in straight away. While the instance takes no new accounts, the page says so
 * and leads to signing in.
 */
export function RegisterView({
  open,
  onDone,
  code = '',
  onSignIn = () => navigate('/login'),
}: {
  open: boolean;
  onDone: () => Promise<void>;
  /** The code of the link to join the person came from; they join with it. */
  code?: string;
  onSignIn?: () => void;
}) {
  const [intent, setIntent] = useState<Intent | null>(code ? 'join' : null);
  const [form, setForm] = useState({ name: '', email: '', password: '' });
  const [typedCode, setTypedCode] = useState('');
  const [accepted, setAccepted] = useState(false);
  const [mailedTo, setMailedTo] = useState<string | null>(null);
  const [busy, run] = useBusy();
  const step = signUpStep(open, intent);

  async function submit(): Promise<void> {
    const sent = registration(form, intent ?? 'found', code || typedCode, currentLanguage(), accepted);
    const answer = await api.post<{ confirmationSent?: boolean }>('/api/register', sent);

    if (answer.confirmationSent) {
      setMailedTo(form.email.trim());
      setForm({ ...form, password: '' });

      return;
    }

    // The request went out with the account; nothing tells whether the code is anybody's.
    if (sent.joinCode && !code) {
      toast(t('If the code is right, the owners of its organization get your request. You hear from them when one of them answers; until then the request gives you no access.'));
    }

    await onDone();
  }

  if (step === 'closed') {
    return <RegistrationClosed onSignIn={onSignIn} />;
  }

  if (mailedTo) {
    return (
      <AuthFrame
        title={t('Check your mail')}
        lead={t('We sent a message to {email}. Open the link in it and sign in there to confirm the address.', { email: mailedTo })}
      >
        <p className="note">
          {intent === 'join'
            ? t('Once the address is confirmed, your request to join goes to the owners of the organization by itself. Until one of them lets you in, it gives you no access.')
            : t('Once the address is confirmed, you name your organization and become its owner.')}
        </p>
        {/* Signed in, the lobby shows what still waits for the address. */}
        <button type="button" className="link-button" onClick={() => navigate('/login')}>
          {t('Sign in')}
        </button>
      </AuthFrame>
    );
  }

  const signIn = (
    <p className="auth-switch muted">
      {t('Already have an account?')}{' '}
      <button type="button" className="link-button" onClick={onSignIn}>
        {t('Sign in')}
      </button>
    </p>
  );

  if (step === 'choose') {
    return (
      <AuthFrame title={t('Create an account')} lead={t('How do you want to start?')}>
        <div className="signup-choices">
          <button type="button" className="signup-choice" onClick={() => setIntent('found')}>
            <strong>{t('Found an organization')}</strong>
            <span className="muted">{t('You become its owner and invite your team. It starts empty.')}</span>
          </button>
          <button type="button" className="signup-choice" onClick={() => setIntent('join')}>
            <strong>{t('Join with a code or link')}</strong>
            <span className="muted">{t('An owner of the organization gave you a code or a link. One of its owners lets you in once you ask.')}</span>
          </button>
        </div>
        {signIn}
      </AuthFrame>
    );
  }

  const lead =
    intent === 'found'
      ? t('Create your account first. Then you name the organization and become its owner.')
      : code
        ? t('Create your account. Your request to join the organization of the link you opened then goes to its owners by itself, and one of them lets you in.')
        : t('Create your account and paste the code or link. Your request to join then goes to the owners of the organization, and one of them lets you in.');

  return (
    <AuthFrame title={intent === 'found' ? t('Found an organization') : t('Join an organization')} lead={lead}>
      <AuthForm
        run={run}
        onSubmit={submit}
        button={
          <Button variant="primary" type="submit" disabled={busy}>
            {busy ? t('Creating the account…') : t('Create account')}
          </Button>
        }
      >
        <Field label={t('Your name')}>
          <input className="input" autoFocus required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} autoComplete="name" />
        </Field>
        <Field label={t('E-mail')}>
          <input className="input" type="email" required value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} autoComplete="email" />
        </Field>
        <Field label={t('Password')} hint={t('At least 8 characters')}>
          <input className="input" type="password" required minLength={8} value={form.password} onChange={(event) => setForm({ ...form, password: event.target.value })} autoComplete="new-password" />
        </Field>
        {intent === 'join' && !code && (
          <Field label={t('Code or link')} hint={t('Paste the code or the whole link. An owner of the organization then accepts or declines your request.')}>
            <input className="input" required value={typedCode} onChange={(event) => setTypedCode(event.target.value)} autoComplete="off" />
          </Field>
        )}
        <AcceptTerms accepted={accepted} onChange={setAccepted} />
      </AuthForm>
      {!code && (
        <button type="button" className="link-button" onClick={() => setIntent(null)}>
          {t('Choose another way')}
        </button>
      )}
      {signIn}
    </AuthFrame>
  );
}

/** What the sign-up page says while the instance takes no new accounts: the way to sign in. */
export function RegistrationClosed({ onSignIn }: { onSignIn: () => void }) {
  return (
    <AuthFrame title={t('Create an account')} lead={t('This instance does not take new accounts. To join an organization here, ask one of its owners for an invitation.')}>
      <Button variant="primary" onClick={onSignIn}>
        {t('Sign in')}
      </Button>
    </AuthFrame>
  );
}

/** Opened from the link of an invitation, which carries its token after the `#`. */
export function InviteView({ signedIn, onSignedIn }: { signedIn: User | null; onSignedIn: () => Promise<void> }) {
  const [token] = useState(() => window.location.hash.slice(1));
  const [offer, setOffer] = useState<InvitationOffer | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [password, setPassword] = useState('');
  const [accepted, setAccepted] = useState(false);
  const [has, setHas] = useState<'account' | 'none' | null>(null);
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

  async function signIn(): Promise<void> {
    await api.post('/api/login', { email: offer?.email ?? '', password });
    setPassword('');
    // The page stays here, with the session's token, and the offer is asked for again.
    await onSignedIn();
  }

  async function submit(): Promise<void> {
    await api.post('/api/invitations/accept', { token, password, ...(accepted && { acceptTerms: true }) });
    // Everything on the page belonged to whoever was signed in before.
    window.location.replace('/');
  }

  if (failure) {
    return (
      <AuthFrame title={t('Invitation')} lead={t('It cannot be used.')}>
        <ErrorNote message={failure} />
        {/* Nothing tells what a link was once it is gone: used, expired, or replaced by a later one. */}
        <p>
          {t('Was it a link to set a new password?')}{' '}
          <button type="button" className="link-button" onClick={() => navigate('/forgot')}>
            {t('Ask for a new one')}
          </button>
        </p>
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
  const step = invitationStep(offer, signedIn !== null, has);
  const another = offer.handedOver && !signedIn && (
    <button
      type="button"
      className="link-button"
      onClick={() => {
        setHas(null);
        setPassword('');
      }}
    >
      {t('Choose another way')}
    </button>
  );

  if (step === 'choose') {
    return (
      <AuthFrame title={t('Hello, {name}', { name: offer.name })} lead={t('{organization} invites you to join it on TeamHub.', { organization })}>
        <div className="signup-choices">
          <button type="button" className="signup-choice" onClick={() => setHas('account')}>
            <strong>{t('I have an account')}</strong>
            <span className="muted">{t('Sign in with {email}, then join.', { email: offer.email })}</span>
          </button>
          <button type="button" className="signup-choice" onClick={() => setHas('none')}>
            <strong>{t('I have no account yet')}</strong>
            <span className="muted">{t('Set a password for {email} and join.', { email: offer.email })}</span>
          </button>
        </div>
      </AuthFrame>
    );
  }

  // An account that can sign in already accepts with its own session: the password stays as it
  // is, and nothing else about the account changes.
  if (step === 'sign-in') {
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
                  <input className="input" type="email" readOnly value={offer.email} autoComplete="username" />
                </Field>
                <Field label={t('Password')}>
                  <input className="input" type="password" autoFocus required value={password} onChange={(event) => setPassword(event.target.value)} autoComplete="current-password" />
                </Field>
              </AuthForm>
            )}
            {!signedIn && <ForgotLink />}
            {another}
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
      {signedIn && (
        <p className="note">
          {offer.handedOver
            ? t('You are signed in as {name}. This invitation is for {email}. If that address has an account, sign out and open the link again; setting a password here makes a new one and signs you in to it.', { name: signedIn.name, email: offer.email })
            : t('You are signed in as {name}. Setting the password signs you in to the invited account instead.', { name: signedIn.name })}
        </p>
      )}
      <AuthForm
        run={run}
        onSubmit={submit}
        button={
          <Button variant="primary" type="submit" disabled={busy}>
            {reset ? t('Set a new password') : t('Set a password and come in')}
          </Button>
        }
      >
        <Field label={t('E-mail')}>
          <input className="input" type="email" readOnly value={offer.email} autoComplete="username" />
        </Field>
        <Field label={t('Password')} hint={t('At least 8 characters')}>
          <input className="input" type="password" autoFocus required minLength={8} value={password} onChange={(event) => setPassword(event.target.value)} autoComplete="new-password" />
        </Field>
        {offer.asksTerms && <AcceptTerms accepted={accepted} onChange={setAccepted} />}
      </AuthForm>
      {another}
    </AuthFrame>
  );
}

/** Whether asking to join, or founding, was refused until the caller's address is confirmed (TEAM-64). */
export function addressUnconfirmed(caught: unknown): boolean {
  return caught instanceof ApiError && caught.code === 'address_unconfirmed';
}

/**
 * Shown where asking to join, or founding an organization (`founding`), was refused because the
 * address is not confirmed yet, while the instance sends mail: the link that confirms it, mailed
 * when the person asks for it.
 */
export function ConfirmAddressNote({ email, founding = false }: { email: string; founding?: boolean }) {
  const [busy, run] = useBusy();

  function send(): void {
    void run(async () => {
      await api.post('/api/me/confirm-address', { language: currentLanguage() });
    }, t('A new link is on its way to {email}', { email }));
  }

  return (
    <div className="note" role="status">
      <p>
        {founding
          ? t('Confirm your e-mail address before you found an organization: open the link we mail to {email}, then try again.', { email })
          : t('Confirm your e-mail address before you ask to join: open the link we mail to {email}, then ask again.', { email })}
      </p>
      <button type="button" className="link-button" disabled={busy} onClick={send}>
        {t('Mail me the link')}
      </button>
    </div>
  );
}

/**
 * Opened from the link to join an organization, which carries its code after the `#` (TEAM-62).
 * Asking needs an account. Somebody signed out either creates one here, which asks with the code
 * by itself once the account may ask (TEAM-64), or signs in and stays on the page; while the
 * instance takes no new accounts, they sign in or ask the owners for an invitation. Somebody
 * signed in asks only once they say so. The answer is the same whatever the code is.
 */
export function JoinView({
  signedIn,
  registrationOpen,
  onSignedIn,
}: {
  signedIn: User | null;
  registrationOpen: boolean;
  onSignedIn: () => Promise<void>;
}) {
  const [code] = useState(() => window.location.hash.slice(1).trim());
  const [form, setForm] = useState({ email: '', password: '' });
  const [mode, setMode] = useState<'choose' | 'register' | 'sign-in'>(() => signedOutJoin(registrationOpen));
  const [asked, setAsked] = useState(false);
  const [unconfirmed, setUnconfirmed] = useState(false);
  const [busy, run] = useBusy();

  async function signIn(): Promise<void> {
    await api.post('/api/login', form);
    setForm({ ...form, password: '' });
    // The page stays here, now with a session to ask with.
    await onSignedIn();
  }

  if (!code) {
    return (
      <AuthFrame title={t('Join an organization')} lead={t('This link has no code. Ask an owner of the organization for the link again.')}>
        <a href="/">{t('Go to TeamHub')}</a>
      </AuthFrame>
    );
  }

  if (asked) {
    return (
      <AuthFrame
        title={t('Join an organization')}
        lead={t('If the code is right, the owners of its organization get your request. You hear from them when one of them answers; until then the request gives you no access.')}
      >
        <a href="/">{t('Go to TeamHub')}</a>
      </AuthFrame>
    );
  }

  if (!signedIn && mode === 'register') {
    // Without mail the new account is signed in and has asked already.
    return (
      <RegisterView
        open={registrationOpen}
        code={code}
        onSignIn={() => setMode('sign-in')}
        onDone={async () => {
          setAsked(true);
          await onSignedIn();
        }}
      />
    );
  }

  if (!signedIn && mode === 'choose') {
    return (
      <AuthFrame title={t('Join an organization')} lead={t('This link asks to join an organization. An owner of the organization then accepts or declines your request.')}>
        <div className="signup-choices">
          <button type="button" className="signup-choice" onClick={() => setMode('register')}>
            <strong>{t('Create an account and ask to join')}</strong>
            <span className="muted">{t('Your request goes to its owners once your account is ready.')}</span>
          </button>
          <button type="button" className="signup-choice" onClick={() => setMode('sign-in')}>
            <strong>{t('I have an account')}</strong>
            <span className="muted">{t('Sign in, then ask to join.')}</span>
          </button>
        </div>
      </AuthFrame>
    );
  }

  if (!signedIn) {
    return (
      <AuthFrame title={t('Join an organization')} lead={t('Sign in to ask to join. An owner of the organization then accepts or declines your request.')}>
        {!registrationOpen && <p className="note">{t('This instance does not take new accounts. Without one, ask an owner of the organization for an invitation.')}</p>}
        <SignInForm run={run} onSubmit={signIn} busy={busy} form={form} setForm={setForm} />
        {registrationOpen && (
          <p className="auth-switch muted">
            {t('No account yet?')}{' '}
            <button type="button" className="link-button" onClick={() => setMode('register')}>
              {t('Create one')}
            </button>
          </p>
        )}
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

type Credentials = { email: string; password: string };

export function SignInForm({ run, onSubmit, busy, form, setForm }: {
  run: typeof attempt;
  onSubmit: () => Promise<void>;
  busy: boolean;
  form: Credentials;
  setForm: (next: Credentials) => void;
}) {
  return (
    <>
      <AuthForm
        run={run}
        onSubmit={onSubmit}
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
    </>
  );
}
