import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react';

import { api } from '../api.ts';
import type { OwnSso } from '../bindings/OwnSso.ts';
import type { SsoDomain } from '../bindings/SsoDomain.ts';
import type { SsoSettings as Settings } from '../bindings/SsoSettings.ts';
import { Icon } from '../components/icon.tsx';
import { Button, ConfirmDialog, ErrorNote, Field, SettingsCard, SkeletonCard, Tag, copyText, useBusy } from '../components/ui.tsx';
import { hereRunner } from '../desktop.ts';
import { t, timeAgo } from '../i18n/index.ts';
import { translateServer } from '../i18n/server.ts';
import { navigate } from '../router.tsx';
import { useRemote, useSession } from '../session.tsx';
import { BrowserOnlyNote } from './auth.tsx';

/** Single sign-on (TEAM-220): the organization's identity provider, whom it lets in, and its domains, which its owners set up. */
export function SsoSettings() {
  const { user } = useSession();
  const settings = useRemote(() => api.get<Settings>('/api/org/sso'), []);
  const [returned, forget] = useReturned();

  if (!settings.data) {
    return settings.error ? <ErrorNote message={settings.error} /> : <SkeletonCard lines={6} />;
  }

  // The next action takes the place of what the last test came to.
  function changed(data: Settings): void {
    settings.set(data);
    forget();
  }

  return (
    <>
      <ProviderCard data={settings.data} returned={returned} onChanged={changed} />
      {settings.data.issuer && <SwitchesCard data={settings.data} onChanged={changed} />}
      {settings.data.issuer && <RequiredCard data={settings.data} onChanged={changed} />}
      <DomainsCard domains={settings.data.domains} mayVouch={user.role === 'admin'} onChanged={changed} />
    </>
  );
}

/** For somebody back from the provider in an organization that is not theirs to set up: what came of it, over the
 * page they get instead. That page waits for the clean address, as the profile's GitHub card reads `error` too. */
export function SsoReturn({ children }: { children: ReactNode }) {
  const [returned] = useReturned();
  const [clean, setClean] = useState(returned === '');

  useEffect(() => setClean(true), []);

  return (
    <>
      <ReturnNote returned={returned} />
      {clean && children}
    </>
  );
}

/** What the provider's return left in the address, read once; the address is clean from then on. */
function useReturned(): [string, () => void] {
  const [returned, setReturned] = useState(() => window.location.search);

  useEffect(() => {
    if (window.location.search) {
      navigate(window.location.pathname, { replace: true });
    }
  }, []);

  return [returned, () => setReturned('')];
}

/** What the server's code for a test that came to nothing means. Only these codes are shown: the address is
 * anybody's to write, so it never chooses the words. */
export function returnError(code: string | null): string | null {
  switch (code) {
    case 'state':
      return t('This sign-in or test was not started in this browser session, took longer than 10 minutes, or the provider was changed meanwhile. Start it again.');
    case 'organization':
      return t('This test was started in another organization. Switch back to it and start the test again.');
    case 'signed-out':
      return t('You were not signed in to TeamHub when the provider sent you back. Start the test again.');
    case 'failed':
      return t('The test could not be finished. Check that you are in the organization you started it in, then start it again.');
    default:
      return null;
  }
}

/** What the trip to the provider came to. That a test went through is said only when the settings say so too,
 * whatever stands in the address; what went wrong with one (`sso=problem`) stands in the settings alone. */
export function ReturnNote({ returned, data }: { returned: string; data?: Settings }) {
  const query = new URLSearchParams(returned);
  const error = returnError(query.get('error'));

  if (error) {
    return <ErrorNote message={error} />;
  }

  return query.get('sso') === 'tested' && data?.testedAt && !data.problem ? (
    <div className="note" role="status">
      <Icon name="info" />
      <span>{t('The test went through: the provider let you in and said who you are.')}</span>
    </div>
  ) : null;
}

type Question = { title: string; body: ReactNode; confirm: string; danger?: boolean };

/**
 * What the buttons of a card share: one thing at a time, a question before what cannot be taken back, and the
 * keyboard's place. While something runs they are `aria-disabled`, as a disabled button loses the focus. A
 * button that is gone with what it did leaves the focus to its domain, or to the card (`home`).
 */
function useActions() {
  const [busy, run] = useBusy();
  const [asked, setAsked] = useState<(Question & { act: () => Promise<unknown> }) | null>(null);
  const home = useRef<HTMLDivElement>(null);
  const pressed = useRef<(Element | null | undefined)[]>([]);

  useEffect(() => {
    if (busy || asked || pressed.current.length === 0) {
      return;
    }

    if (document.activeElement === document.body) {
      takeFocus(pressed.current.find((element) => element?.isConnected));
    }

    pressed.current = [];
  });

  function act(work: () => Promise<void>, done?: string, question?: Question): void {
    if (busy) {
      return;
    }

    const button = document.activeElement;
    pressed.current = [button, button?.closest('[role="group"]'), home.current];

    if (question) {
      // `run` says what failed, so the question closes and what was entered is still there.
      setAsked({ ...question, act: () => run(work, done) });
    } else {
      void run(work, done);
    }
  }

  // The words of the question take the focus: they are read out, and Tab goes on from them to its buttons.
  const dialog = asked && (
    <ConfirmDialog
      title={asked.title}
      body={
        <div className="question-text" tabIndex={-1} ref={takeFocus}>
          {asked.body}
        </div>
      }
      confirm={asked.confirm}
      danger={asked.danger}
      onConfirm={async () => void (await asked.act())}
      onClose={() => setAsked(null)}
    />
  );

  return { waits: busy || undefined, act, home, dialog };
}

function takeFocus(element: Element | null | undefined): void {
  if (element instanceof HTMLElement) {
    element.focus({ preventScroll: true });
  }
}

/** Whom the provider lets in: only the organization's own people, or also whoever comes from there. */
export function SwitchesCard({ data, onChanged }: { data: Settings; onChanged: (data: Settings) => void }) {
  const { waits, act, home } = useActions();
  const works = data.testedAt !== null && data.problem === null;
  const set = (switches: Partial<Pick<Settings, 'enabled' | 'jit'>>) => act(async () => onChanged(await api.patch<Settings>('/api/org/sso', switches)), t('Saved'));

  return (
    <SettingsCard
      title={t('Who signs in this way')}
      lead={t('Taking somebody’s access away at the provider does not end their API tokens and connected apps in TeamHub: remove them from the organization too.')}
    >
      <div className="form" ref={home} tabIndex={-1}>
        {!data.enabled && !works && <p className="note">{t('Test the sign-in first: people can use it once a test has gone through.')}</p>}
        {!data.required && !data.domains.some((domain) => domain.verifiedAt) && <p className="note">{t('Nobody can use it before a domain is proven below: people find the sign-in by the domain of their address.')}</p>}
        <Switch
          name="enabled"
          label={t('People of this organization may sign in with their company account')}
          hint={t('Whoever has a password here and never confirmed their address connects the company account in their profile first. Switched off, nobody signs in this way any more; whoever is signed in stays so for up to a day. Removing the provider ends that at once.')}
          checked={data.enabled}
          disabled={!data.enabled && !works}
          waits={waits}
          onChange={(enabled) => set({ enabled })}
        />
        <Switch
          name="jit"
          label={t('Whoever the provider lets in may join as a member, without an invitation')}
          hint={t('For addresses in a proven domain. They get an account if they have none, also while registration is closed here. Somebody you removed comes back only by invitation.')}
          checked={data.jit}
          disabled={!data.enabled}
          waits={waits}
          onChange={(jit) => set({ jit })}
        />
      </div>
    </SettingsCard>
  );
}

/** Whether the provider is the only way in for the organization's members (`sso::required`), and what goes with it. */
export function RequiredCard({ data, onChanged }: { data: Settings; onChanged: (data: Settings) => void }) {
  const [password, setPassword] = useState('');
  const { waits, act, home } = useActions();
  const { required } = data;
  const ready = data.enabled && data.testedAt !== null && data.problem === null;

  function change(event: FormEvent): void {
    event.preventDefault();
    act(async () => {
      onChanged(await api.patch<Settings>('/api/org/sso', required ? { required: false } : { required: true, currentPassword: password }));
      setPassword('');
    }, t('Saved'));
  }

  return (
    <SettingsCard
      title={t('Company account only')}
      lead={
        required
          ? t('Members get into this organization only with their company account.')
          : t('Members get into this organization with a password as well. You can let them in only with their company account.')
      }
    >
      <div className="form" ref={home} tabIndex={-1}>
        <p>{required ? t('While this is on:') : t('Once you switch this on:')}</p>
        <ul>
          <li>{t('A member’s password no longer opens this organization, and whoever is signed in here with one is signed out of it. Their other organizations stay as they are.')}</li>
          <li>{t('Their own account stays theirs. With their password they open it alone, with nothing of this organization, to join another one, change their address and password, or delete it.')}</li>
          <li>{t('Everybody but the owners needs an account at the provider, people from outside your company too. Whoever has not connected it yet does so on the way in, after their password.')}</li>
          <li>{t('Owners and the administrator of this instance keep their passwords, in case the provider stops working. The audit log has each time they come in with one.')}</li>
          <li>{t('API tokens, paired desktop apps and connected apps keep working until the person is removed from the organization. Taking somebody’s access away at the provider does not end them.')}</li>
          <li>{t('Whoever comes in through the provider uses GitHub here only on the repositories that the organization’s GitHub App installation reaches.')}</li>
          <li>{t('Switching the sign-in off, removing the provider or entering another one lets members in with their passwords again.')}</li>
        </ul>
        {!required && !ready && <p className="note">{t('Let people sign in with their company account first, after a test that went through.')}</p>}
        <form className="form" onSubmit={change}>
          {!required && ready && (
            <Field label={t('Current password')}>
              <input className="input" type="password" required autoComplete="current-password" value={password} onChange={(event) => setPassword(event.target.value)} />
            </Field>
          )}
          <div>
            <Button type="submit" variant={required ? 'default' : 'primary'} disabled={!required && !ready} aria-disabled={waits}>
              {required ? t('Allow passwords again') : t('Require the company account')}
            </Button>
          </div>
        </form>
      </div>
    </SettingsCard>
  );
}

function Switch({ name, label, hint, checked, disabled, waits, onChange }: { name: string; label: string; hint: string; checked: boolean; disabled: boolean; waits: true | undefined; onChange: (on: boolean) => void }) {
  return (
    <div className="field">
      <label className="check">
        <input type="checkbox" checked={checked} disabled={disabled} aria-disabled={waits} aria-describedby={`sso-${name}`} onChange={(event) => onChange(event.target.checked)} />
        <span>{label}</span>
      </label>
      <span className="field-hint" id={`sso-${name}`}>
        {hint}
      </span>
    </div>
  );
}

/** All that goes with a provider that is no longer the organization's. */
export function WhatEnds({ issuer }: { issuer: string }) {
  return (
    <>
      <p>{t('What {issuer} let in ends at once:', { issuer })}</p>
      <ul>
        <li>{t('sign-ins through it: those people are signed out')}</li>
        <li>{t('API tokens, paired desktop apps and connected apps made in those sign-ins')}</li>
        <li>{t('runner credentials made in them: the runners that use them stop')}</li>
        <li>{t('scheduled tasks last saved in them: they are switched off')}</li>
        <li>{t('queued agent runs and test jobs asked for in them: no runner takes them')}</li>
      </ul>
      <p>{t('The domains stay, and everybody who has a password here signs in with it.')}</p>
    </>
  );
}

export function ProviderCard({ data, returned, onChanged }: { data: Settings; returned: string; onChanged: (data: Settings) => void }) {
  const [form, setForm] = useState(() => entered(data));
  const { waits, act, home, dialog } = useActions();
  const { issuer } = data;
  const anotherIssuer = issuer !== null && form.issuer.trim() !== issuer;
  const unsaved = form.issuer.trim() !== (issuer ?? '') || form.clientId.trim() !== (data.clientId ?? '') || form.clientSecret.trim() !== '';

  function keep(settings: Settings): void {
    setForm(entered(settings));
    onChanged(settings);
  }

  function save(event: FormEvent): void {
    event.preventDefault();
    const { clientSecret, ...provider } = form;
    const question = anotherIssuer
      ? { title: t('Replace the identity provider?'), body: <WhatEnds issuer={issuer} />, confirm: t('Replace the provider'), danger: true }
      : undefined;

    act(async () => keep(await api.put<Settings>('/api/org/sso', { ...provider, ...(clientSecret.trim() ? { clientSecret } : {}) })), t('Saved'), question);
  }

  function test(): void {
    act(async () => {
      window.location.assign((await api.post<{ url: string }>('/api/org/sso/test', {})).url);
    });
  }

  function remove(): void {
    act(async () => keep(await api.del<Settings>('/api/org/sso')), t('Identity provider removed'), {
      title: t('Remove the identity provider?'),
      body: <WhatEnds issuer={issuer ?? ''} />,
      confirm: t('Remove the provider'),
      danger: true,
    });
  }

  return (
    <SettingsCard
      title={t('Identity provider')}
      lead={t('The service your company’s people sign in with, over OpenID Connect. Make an application for TeamHub there, enter it here, then test it: you sign in at the provider and come back here.')}
    >
      <div className="form" ref={home} tabIndex={-1}>
        <ReturnNote returned={returned} data={data} />
        {issuer && (
          <div className="sso-entry">
            <div>
              <strong>{issuer}</strong> {data.problem ? <Tag tone="red">{t('the last test failed')}</Tag> : data.testedAt ? <Tag tone="green">{t('tested')}</Tag> : <Tag>{t('not tested yet')}</Tag>}
              {data.testedAt && <div className="muted">{t('A test last went through {when}.', { when: timeAgo(data.testedAt) })}</div>}
            </div>
            {data.problem && <ErrorNote message={translateServer(data.problem)} />}
            {hereRunner() && <BrowserOnlyNote />}
            <div className="inline-form">
              <Button aria-disabled={waits} disabled={unsaved || hereRunner() !== null} onClick={test}>
                {t('Test the sign-in')}
              </Button>
              <Button variant="danger" aria-disabled={waits} onClick={remove}>
                {t('Remove the provider')}
              </Button>
              {unsaved && <span className="muted">{t('Save your changes before the test.')}</span>}
            </div>
          </div>
        )}
        <CopyRow label={t('Redirect address')} value={data.callbackUrl} hint={t('Enter it at the provider, which may call it a redirect URI or a callback URL.')} />
        <form className="form" onSubmit={save}>
          <Field label={t('Issuer')} hint={t('The address the provider calls its issuer. It starts with https://, and TeamHub finds the provider’s other addresses there.')}>
            <input className="input input-mono" inputMode="url" autoComplete="off" autoCapitalize="none" spellCheck={false} required value={form.issuer} onChange={(event) => setForm({ ...form, issuer: event.target.value })} />
          </Field>
          <Field label={t('Client ID')}>
            <input className="input input-mono" autoComplete="off" autoCapitalize="none" spellCheck={false} required value={form.clientId} onChange={(event) => setForm({ ...form, clientId: event.target.value })} />
          </Field>
          <Field label={t('Client secret')} hint={secretHint(data, anotherIssuer)}>
            <input
              className="input input-mono"
              type="password"
              autoComplete="off"
              required={anotherIssuer || !data.clientSecretHint}
              value={form.clientSecret}
              onChange={(event) => setForm({ ...form, clientSecret: event.target.value })}
            />
          </Field>
          <div>
            <Button variant="primary" type="submit" aria-disabled={waits}>
              {t('Save')}
            </Button>
          </div>
        </form>
      </div>
      {dialog}
    </SettingsCard>
  );
}

const entered = (data: Settings) => ({ issuer: data.issuer ?? '', clientId: data.clientId ?? '', clientSecret: '' });

function secretHint(data: Settings, anotherIssuer: boolean): string {
  if (anotherIssuer) {
    return t('Another issuer needs a secret of its own: the stored one is not sent to it.');
  }

  return data.clientSecretHint ? t('A secret is stored ({hint}). Leave blank to keep it.', { hint: data.clientSecretHint }) : t('It is stored encrypted and never shown again.');
}

export function DomainsCard({ domains, mayVouch, onChanged }: { domains: SsoDomain[]; mayVouch: boolean; onChanged: (data: Settings) => void }) {
  const [domain, setDomain] = useState('');
  const { waits, act, home, dialog } = useActions();

  function add(event: FormEvent): void {
    event.preventDefault();
    act(async () => {
      onChanged(await api.post<Settings>('/api/org/sso/domains', { domain }));
      setDomain('');
    }, t('Domain added'));
  }

  const prove = (name: string, vouch: boolean) => async () => onChanged(await api.post<Settings>('/api/org/sso/domains/verify', { domain: name, vouch }));

  return (
    <SettingsCard title={t('Domains')} lead={t('The domains of your company’s e-mail addresses. A TXT record in DNS proves that a domain is yours; it counts for one organization at a time.')}>
      <div className="form" ref={home} tabIndex={-1}>
        {domains.length === 0 && <p className="muted">{t('No domains yet.')}</p>}
        {domains.map(({ domain: name, record, verifiedAt }) => (
          <div key={name} className="sso-entry" role="group" aria-label={name} tabIndex={-1}>
            <div className="key-row-head">
              <strong>{name}</strong>
              {verifiedAt ? <Tag tone="green">{t('proven')}</Tag> : <Tag>{t('not proven yet')}</Tag>}
              {verifiedAt && <span className="muted">{timeAgo(verifiedAt)}</span>}
            </div>
            {!verifiedAt && <CopyRow label={t('TXT record')} value={record} hint={t('Add it in DNS to {domain} itself, not to a subdomain, then check it here.', { domain: name })} />}
            <div className="inline-form">
              {!verifiedAt && (
                <Button aria-disabled={waits} onClick={() => act(prove(name, false), t('The domain is proven'))}>
                  {t('Check the record')}
                </Button>
              )}
              {!verifiedAt && mayVouch && (
                <Button
                  aria-disabled={waits}
                  onClick={() =>
                    act(prove(name, true), t('The domain is proven'), {
                      title: t('Vouch for {domain}?', { domain: name }),
                      body: t('As the administrator of this instance you say that the domain is this organization’s. It counts as proven without a TXT record, and the audit log keeps that you vouched for it.'),
                      confirm: t('Vouch'),
                    })
                  }
                >
                  {t('Vouch')}
                </Button>
              )}
              <Button
                variant="danger"
                aria-disabled={waits}
                onClick={() =>
                  act(async () => onChanged(await api.del<Settings>(`/api/org/sso/domains/${encodeURIComponent(name)}`)), t('Domain removed'), {
                    title: t('Remove the domain {domain}?', { domain: name }),
                    body: t('Nobody gets to the provider with an address in it any more. Whoever has a company account connected still signs in by entering an address in another proven domain of your organization; without one, people get there only after typing their password, and only while members need the company account. With Google, the Workspace’s own domain has to stay proven too. Another organization on this server may prove the domain. Added again, it needs a new TXT record.'),
                    confirm: t('Remove'),
                    danger: true,
                  })
                }
              >
                {t('Remove')}
              </Button>
            </div>
          </div>
        ))}
        <form className="form" onSubmit={add}>
          <Field label={t('Domain')} hint={t('For example example.com')}>
            <input className="input" inputMode="url" autoComplete="off" autoCapitalize="none" spellCheck={false} required value={domain} onChange={(event) => setDomain(event.target.value)} />
          </Field>
          <div>
            <Button type="submit" aria-disabled={waits}>
              {t('Add domain')}
            </Button>
          </div>
        </form>
      </div>
      {dialog}
    </SettingsCard>
  );
}

/** What the server's code for connecting one's company account means, as `returnError`. */
export function connectError(code: string | null): string | null {
  switch (code) {
    case 'state':
      return t('This was not started in this browser session, took longer than 10 minutes, or the provider was changed meanwhile. Connect it again.');
    case 'organization':
      return t('This was started in another organization. Switch back to it and connect the account there.');
    case 'declined':
      return t('Your company’s page did not let you in, or you cancelled the sign-in. Nothing was connected.');
    case 'provider':
      return t('Your company’s sign-in does not work right now. Nothing was connected; try again in a while, or tell an owner.');
    case 'foreign':
      return t('The account you signed in with there is not your company’s. Nothing was connected; sign in there with the company account.');
    case 'taken':
      return t('That company account is connected to another TeamHub account, or yours has one already. Nothing was connected.');
    case 'signed-out':
      return t('You were not signed in to TeamHub when the provider sent you back. Connect the account again.');
    case 'failed':
      return t('The company account could not be connected. Try again.');
    default:
      return null;
  }
}

/** The person's own company account, in their profile: connected with their password, so that they sign in with either. */
export function CompanyAccountCard() {
  const own = useRemote(() => api.get<OwnSso>('/api/me/sso'), []);
  const [returned, forget] = useReturned();

  return (
    <CompanyAccount
      own={own.data}
      returned={returned}
      onChanged={async () => {
        forget();
        await own.reload();
      }}
    />
  );
}

export function CompanyAccount({ own, returned, onChanged }: { own: OwnSso | undefined; returned: string; onChanged: () => Promise<unknown> }) {
  const [password, setPassword] = useState('');
  const { waits, act, home, dialog } = useActions();
  const outcome = new URLSearchParams(returned).get('sso');
  const error = connectError(outcome);

  if (!own?.issuer) {
    // Also in an organization that has no such sign-in, where somebody may have come back to.
    return error && <ErrorNote message={error} />;
  }

  function connect(event: FormEvent): void {
    event.preventDefault();
    act(async () => {
      window.location.assign((await api.post<{ url: string }>('/api/me/sso', { currentPassword: password })).url);
    });
  }

  function disconnect(): void {
    act(
      async () => {
        await api.del('/api/me/sso');
        await onChanged();
      },
      t('Company account disconnected'),
      {
        title: t('Disconnect your company account?'),
        body: (
          <>
            <p>{t('What you made while signed in with it ends at once: those sessions, API tokens, paired desktop apps, connected apps, runner credentials and queued runs. Scheduled tasks saved then are switched off.')}</p>
            <p>{t('Your password works as before. Signing in with the company account again may connect it again.')}</p>
          </>
        ),
        confirm: t('Disconnect'),
        danger: true,
      },
    );
  }

  return (
    <SettingsCard title={t('Company account')} lead={t('Your organization’s people sign in at {issuer}. Connected to your account here, it lets you into this organization.', { issuer: own.issuer })}>
      <div className="form" ref={home} tabIndex={-1}>
        {error && <ErrorNote message={error} />}
        {outcome === 'connected' && own.connectedAt && (
          <div className="note" role="status">
            <Icon name="info" />
            <span>{t('Your company account is connected.')}</span>
          </div>
        )}
        {own.connectedAt ? (
          <div className="inline-form">
            <span>{t('Connected {when}.', { when: timeAgo(own.connectedAt) })}</span>
            <Button variant="danger" aria-disabled={waits} onClick={disconnect}>
              {t('Disconnect')}
            </Button>
          </div>
        ) : hereRunner() ? (
          <BrowserOnlyNote />
        ) : (
          <form className="form" onSubmit={connect}>
            <Field label={t('Current password')} hint={t('You go on to your company’s page, sign in there and come back here.')}>
              <input className="input" type="password" required autoComplete="current-password" value={password} onChange={(event) => setPassword(event.target.value)} />
            </Field>
            <div>
              <Button type="submit" aria-disabled={waits}>
                {t('Connect')}
              </Button>
            </div>
          </form>
        )}
      </div>
      {dialog}
    </SettingsCard>
  );
}

/** A value to enter somewhere else, with its button. */
function CopyRow({ label, value, hint }: { label: string; value: string; hint: string }) {
  return (
    <div className="field">
      <span className="field-label">{label}</span>
      <div className="copy-row">
        <code className="code-block">{value}</code>
        <Button
          icon="copy"
          aria-label={t('Copy: {label}', { label })}
          onClick={async ({ currentTarget }) => {
            await copyText(value);
            // Over plain HTTP the text is copied through a field that takes the focus and goes.
            currentTarget.focus({ preventScroll: true });
          }}
        >
          {t('Copy')}
        </Button>
      </div>
      <span className="field-hint">{hint}</span>
    </div>
  );
}
