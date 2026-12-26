import { useEffect, useState } from 'react';

import { api, errorMessage, type CompanyAsked } from '../api.ts';
import type { SsoFinish } from '../bindings/SsoFinish.ts';
import { AcceptTerms } from '../components/legal.tsx';
import { Button, ErrorNote, Field, Skeleton, SkeletonForm, SkeletonGroup, SkeletonText, useBusy } from '../components/ui.tsx';
import { hereRunner } from '../desktop.ts';
import { t } from '../i18n/index.ts';
import { onSite } from '../links.ts';
import { navigate, useSearchParams } from '../router.tsx';
import { AuthForm, AuthFrame, BrowserOnlyNote } from './auth.tsx';

/** Where the page somebody wanted waits in this tab while they are at the provider, which sends them back to `/`. */
const WANTED = 'team-hub:wanted';

/** The pages for whoever is not signed in: nothing to come back to once they are. */
const OUTSIDE = ['/login', '/register', '/invite', '/join', '/confirm'];

/** Keeps the page on screen for after the company's page; `stay` is false where it is not one of the organization gone into. */
function keepPage(stay: boolean): void {
  try {
    if (stay && !OUTSIDE.includes(window.location.pathname)) {
      window.sessionStorage.setItem(WANTED, window.location.pathname + window.location.search);
    } else {
      window.sessionStorage.removeItem(WANTED);
    }
  } catch {
    // Storage may be switched off: they come in on the start page.
  }
}

/** To the page that asks for a company address, keeping the one on screen for after it. */
export function toCompanySignIn(): void {
  keepPage(true);
  navigate('/sso');
}

/** The page somebody wanted before they went to the provider. Asked once: whoever is signed in is past it. */
export function wantedPage(): string | null {
  try {
    const wanted = window.sessionStorage.getItem(WANTED);
    window.sessionStorage.removeItem(WANTED);

    return wanted && onSite(wanted, window.location.origin).slice(window.location.origin.length);
  } catch {
    return null;
  }
}

/** What the server's code for a sign-in that came to nothing means. Only these codes are shown: the address is
 * anybody's to write, so it never chooses the words. */
export function signInError(code: string | null): string | null {
  switch (code) {
    case 'state':
      return t('This sign-in was not started in this browser, took longer than 10 minutes, or your organization changed something about it meanwhile. Start again.');
    case 'declined':
      return t('Your company’s page did not let you in, or you cancelled the sign-in. Start again, or ask whoever looks after accounts in your company.');
    case 'provider':
      return t('Your company’s sign-in does not work right now. Try again in a while, or tell an owner of your organization in TeamHub.');
    case 'refused':
      return t('Your company’s sign-in does not let this account in here. If you were invited, open the link in the invitation, or ask an owner for a new one if it has run out. If you have a password, sign in with it: you are then led to your company’s page, or you connect your company account in Settings → Profile.');
    case 'taken':
      return t('That company account is connected to somebody else’s TeamHub account, or yours is connected to another company account. Sign in there with the one you used before, or ask an owner of your organization.');
    case 'frozen':
      return t('Your organization can only be read right now, so nobody new gets in.');
    case 'full':
      return t('Your organization has as many people as it may have here, so nobody new gets in. Tell one of its owners.');
    case 'busy':
      return t('Too many attempts. Try again in a few minutes.');
    case 'failed':
      return t('The sign-in could not be finished. Start again.');
    default:
      return null;
  }
}

/**
 * Signing in through the identity provider of one's organization (TEAM-220). The address only says whose provider it
 * is; nothing here tells whether it has an account. The provider sends the browser back to `/`, to `SsoFinishView`,
 * or here with what went wrong.
 */
export function SsoView() {
  const returned = signInError(useSearchParams().get('error'));
  const [tried, setTried] = useState(false);
  const [email, setEmail] = useState('');
  const [busy, run] = useBusy();

  async function submit(): Promise<void> {
    setTried(true);
    window.location.assign((await api.post<{ url: string }>('/api/sso/start', { email })).url);
  }

  return (
    <AuthFrame title={t('Sign in with your company')} lead={t('Type your work e-mail address. You sign in on your company’s page and come back here.')}>
      {returned && !tried && <ErrorNote message={returned} />}
      <AuthForm
        run={run}
        onSubmit={submit}
        button={
          <Button variant="primary" type="submit" disabled={busy}>
            {t('Continue')}
          </Button>
        }
      >
        <Field label={t('Work e-mail address')}>
          <input className="input" type="email" autoFocus required value={email} onChange={(event) => setEmail(event.target.value)} autoComplete="username" />
        </Field>
      </AuthForm>
      <p className="auth-switch muted">
        <button type="button" className="link-button" onClick={() => navigate('/login')}>
          {t('Sign in with a password')}
        </button>
      </p>
    </AuthFrame>
  );
}

/**
 * In place of the page whose request was refused: the password was right, but the organization lets its members in only
 * through its provider. Signed in there, they are connected to the account whose password it was. Somebody `signedIn`
 * already, to another organization or to their own account alone, has not typed it for this, and is asked for it.
 * Whoever has just typed it may go to their own account instead (`onOwnAccount`), which holds nothing of the
 * organization's (`OwnAccount` in the lobby).
 */
export function CompanyOnlyView({ asked, signedIn, onBack, onOwnAccount }: { asked: CompanyAsked; signedIn: 'organization' | 'account' | null; onBack: () => void; onOwnAccount: () => Promise<void> }) {
  const { email, organizations } = asked;
  const [orgId, setOrgId] = useState(organizations[0]?.id);
  const [password, setPassword] = useState(asked.password);
  const [busy, run] = useBusy();
  const several = organizations.length > 1;
  const back = (
    <p className="auth-switch muted">
      <button type="button" className="link-button" onClick={onBack}>
        {t('Back')}
      </button>
    </p>
  );

  async function submit(): Promise<void> {
    const { url } = await api.post<{ url: string }>('/api/sso/required', { email, password, orgId });
    keepPage(!signedIn || new URLSearchParams(window.location.search).has('org'));
    window.location.assign(url);
  }

  async function openOwnAccount(): Promise<void> {
    await api.post('/api/login', { email, password, ownAccount: true });
    await onOwnAccount();
  }

  const ownAccount = !signedIn && asked.password !== '' && (
    <>
      <Button disabled={busy} onClick={() => void run(openOwnAccount)}>
        {t('Open only my own account')}
      </Button>
      <p className="muted">{t('For invitations and other organizations, your address and password, or to delete the account. Nothing of the company is there.')}</p>
    </>
  );

  if (hereRunner()) {
    return (
      <AuthFrame title={t('Sign in with your company')} lead={t('Only a company account lets you into {organization}.', { organization: organizations.map(({ name }) => name).join(', ') })}>
        <BrowserOnlyNote />
        {ownAccount}
        {back}
      </AuthFrame>
    );
  }

  return (
    <AuthFrame
      title={t('Sign in with your company')}
      lead={
        several
          ? t('Your organizations let their members in only with a company account. Choose one; you sign in on its company’s page and come back here.')
          : t('{organization} lets its members in only with a company account. You sign in on your company’s page and come back here.', { organization: organizations[0]?.name ?? '' })
      }
    >
      <AuthForm
        run={run}
        onSubmit={submit}
        button={
          <Button variant="primary" type="submit" autoFocus={!several && asked.password !== ''} disabled={busy}>
            {t('Continue')}
          </Button>
        }
      >
        {several && (
          <Field label={t('Organization')}>
            <select className="input" autoFocus value={orgId} onChange={(event) => setOrgId(Number(event.target.value))}>
              {organizations.map(({ id, name }) => (
                <option key={id} value={id}>
                  {name}
                </option>
              ))}
            </select>
          </Field>
        )}
        {asked.password === '' && (
          <Field label={t('Password')} hint={t('The password of your TeamHub account {email}', { email })}>
            <input className="input" type="password" autoFocus={!several} required value={password} onChange={(event) => setPassword(event.target.value)} autoComplete="current-password" />
          </Field>
        )}
        <p className="note">
          {t('The company account you sign in with there is connected to your TeamHub account {email}.', { email })}{' '}
          {signedIn === 'organization' && t('You are then in this organization alone. To get back to your others, sign out and sign in with your password.')}
          {signedIn === 'account' && t('You are then in this organization alone. To get back to your own account, sign out and sign in with your password.')}
        </p>
      </AuthForm>
      {ownAccount}
      {back}
    </AuthFrame>
  );
}

/** Whoever the provider let in and who is not one of the organization's people yet, or has no account, says yes here. */
export function SsoFinishView() {
  const [offer, setOffer] = useState<SsoFinish | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  useEffect(() => {
    api
      .get<SsoFinish>('/api/sso/finish')
      .then(setOffer)
      .catch((caught) => setFailure(errorMessage(caught)));
  }, []);

  if (failure) {
    return (
      <AuthFrame title={t('Sign in with your company')} lead={t('The sign-in did not work.')}>
        <ErrorNote message={failure} />
        <Button variant="primary" onClick={() => navigate('/sso')}>
          {t('Start again')}
        </Button>
      </AuthFrame>
    );
  }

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

  return <FinishForm offer={offer} />;
}

export function FinishForm({ offer }: { offer: SsoFinish }) {
  const { organization, email, asksTerms } = offer;
  const [accepted, setAccepted] = useState(false);
  const [busy, run] = useBusy();

  async function submit(): Promise<void> {
    await api.post('/api/sso/finish', { acceptTerms: accepted });
    // Everything on the page belonged to whoever was signed in before.
    window.location.replace('/');
  }

  return (
    <AuthFrame
      title={t('Join {organization}', { organization })}
      lead={t('You signed in at your company. You join with the TeamHub account of {email}; if there is none yet, you get one.', { email })}
    >
      <AuthForm
        run={run}
        onSubmit={submit}
        button={
          <Button variant="primary" type="submit" autoFocus={!asksTerms} disabled={busy}>
            {t('Join and sign in')}
          </Button>
        }
      >
        <p className="note">{t('Its owners and people see your name and address. This sign-in lets you into this organization alone.')}</p>
        {asksTerms && <AcceptTerms accepted={accepted} onChange={setAccepted} />}
      </AuthForm>
    </AuthFrame>
  );
}
