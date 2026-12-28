import { useEffect, useRef, useState, type FormEvent } from 'react';

import { Button, ErrorNote, Field } from '@web/components/ui.tsx';
import { t } from '@web/i18n/index.ts';
import { translateServer } from '@web/i18n/server.ts';
import { core } from '../api.ts';
import type { ConnectionStatus } from '../bindings/ConnectionStatus.ts';
import type { PairingView } from '../bindings/PairingView.ts';
import { openExternal, signIn } from '../bridge.ts';

/** What went wrong, in the language of the interface: most often it is the server's own sentence. */
function messageOf(reason: unknown): string {
  return translateServer(reason instanceof Error ? reason.message : String(reason));
}

/** `ABCD2345` as two groups, the way the server's page shows it. */
function grouped(code: string): string {
  return code.length === 8 ? `${code.slice(0, 4)}-${code.slice(4)}` : code;
}

/** The page of the server where the person says yes, in their browser: a company account can sign in only there. */
const openPage = (pairing: PairingView): Promise<void> => openExternal(`${pairing.serverUrl}${pairing.path}`);

/**
 * The request to connect is made and waits for its person: the code here, and the server's
 * own page in their browser, where they sign in and say yes (`docs/desktop-pairing.md`).
 */
function Pairing({ pairing, onCancel }: { pairing: PairingView; onCancel: () => void }) {
  return (
    <div className="center-screen">
      <div className="auth-card">
        <div className="auth-brand">
          <span className="brand-mark" />
          TeamHub
        </div>
        <h1>{t('Sign in and confirm')}</h1>
        <p className="muted">{t('Sign in to {server} in your browser, then confirm that the page there shows this code.', { server: pairing.serverUrl })}</p>
        <p className="desk-pair-code">{grouped(pairing.code)}</p>
        <p className="muted">{t('Once you confirm, the server hands the app a token of its own, kept in the keychain of this computer. The tracker in this window stays signed out: it takes only a password, not a company account.')}</p>
        <div className="desk-pair-waiting" role="status">
          <span className="pulse-dot" aria-hidden="true" />
          <span className="muted">{t('Waiting for you to confirm…')}</span>
        </div>
        <div className="inline-form">
          <Button icon="external" autoFocus onClick={() => void openPage(pairing).catch(() => undefined)}>
            {t('Open the page again')}
          </Button>
          <Button onClick={onCancel}>{t('Cancel')}</Button>
        </div>
      </div>
    </div>
  );
}

/** The first screen: the server's address, and the e-mail address and password of an account there. */
export function ConnectView({ status, onConnected }: { status: ConnectionStatus; onConnected: (status: ConnectionStatus) => void }) {
  const [url, setUrl] = useState(status.serverUrl ?? '');
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [token, setToken] = useState('');
  const [busy, setBusy] = useState(false);
  const [pairing, setPairing] = useState<PairingView | undefined>();
  const [error, setError] = useState<string | undefined>(status.serverUrl && !status.hasToken ? (status.error ?? undefined) : undefined);
  // The request this view is waiting for; an answer to one that was given up is not shown.
  const current = useRef<string | undefined>(undefined);

  // Leaving the screen gives the request up.
  useEffect(
    () => () => {
      if (current.current) {
        void core.pairCancel().catch(() => undefined);
      }
    },
    [],
  );

  async function withPassword(event: FormEvent): Promise<void> {
    event.preventDefault();
    setBusy(true);
    setError(undefined);

    try {
      const connected = await signIn<ConnectionStatus>(url, email, password);

      setPassword('');
      onConnected(connected);
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBusy(false);
    }
  }

  async function inBrowser(): Promise<void> {
    setBusy(true);
    setError(undefined);

    try {
      const started = await core.pairStart(url);

      current.current = started.code;

      await openPage(started);
      setPairing(started);

      const connected = await core.pairWait();

      if (current.current === started.code) {
        current.current = undefined;
        onConnected(connected);
      }
    } catch (reason) {
      // Giving up is not an error to show.
      if (current.current) {
        setError(messageOf(reason));
      }

      current.current = undefined;
      setPairing(undefined);
    } finally {
      setBusy(false);
    }
  }

  function cancel(): void {
    current.current = undefined;
    setPairing(undefined);
    void core.pairCancel().catch(() => undefined);
  }

  async function withToken(event: FormEvent): Promise<void> {
    event.preventDefault();
    setBusy(true);
    setError(undefined);

    try {
      onConnected(await core.connect(url, token));
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBusy(false);
    }
  }

  if (pairing) {
    return <Pairing pairing={pairing} onCancel={cancel} />;
  }

  return (
    <div className="center-screen">
      <div className="auth-card">
        <div className="auth-brand">
          <span className="brand-mark" />
          TeamHub
        </div>
        <h1>{t('Connect to your TeamHub')}</h1>
        <p className="muted">{t('Sign in with the account you use in the browser. The password goes to your server and is kept nowhere; the app gets a token of its own, in the keychain of this computer.')}</p>
        <form className="form" onSubmit={withPassword}>
          <Field label={t('Server address')}>
            <input className="input" placeholder="https://hub.example.com" value={url} onChange={(event) => setUrl(event.target.value)} autoFocus={!url} required />
          </Field>
          <Field label={t('E-mail')}>
            <input className="input" type="email" value={email} onChange={(event) => setEmail(event.target.value)} autoComplete="username" autoFocus={Boolean(url)} required />
          </Field>
          <Field label={t('Password')}>
            <input className="input" type="password" value={password} onChange={(event) => setPassword(event.target.value)} autoComplete="current-password" required />
          </Field>
          {error && <ErrorNote message={error} />}
          <Button variant="primary" type="submit" disabled={busy}>
            {busy ? t('Connecting…') : t('Sign in')}
          </Button>
        </form>
        {/* The server's own page, in the browser. */}
        <button type="button" className="link-button" disabled={!/^https?:\/\/./.test(url.trim())} onClick={() => void openExternal(`${url.trim().replace(/\/+$/, '')}/forgot`)}>
          {t('Forgot your password?')}
        </button>
        <p className="muted">{t('With a company account, or to keep your password out of the app: the app shows a code, you sign in in your browser and confirm the code there.')}</p>
        <Button disabled={busy || !url.trim()} onClick={() => void inBrowser()}>
          {t('Sign in with the browser')}
        </Button>
        <details className="desk-advanced">
          <summary>{t('Other ways to connect')}</summary>
          <form className="form" onSubmit={withToken}>
            <p className="muted">{t('Or paste an API token, for a computer where nobody can sign in. Create one in TeamHub under Settings → API tokens; it is kept in the keychain of this computer and nowhere else.')}</p>
            <Field label={t('API token')}>
              <input className="input input-mono" type="password" placeholder="th_…" value={token} onChange={(event) => setToken(event.target.value)} autoComplete="off" required />
            </Field>
            <div>
              <Button type="submit" disabled={busy || !url.trim()}>
                {t('Connect')}
              </Button>
            </div>
          </form>
        </details>
      </div>
    </div>
  );
}
