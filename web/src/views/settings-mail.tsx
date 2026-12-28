import { useState } from 'react';

import { api } from '../api.ts';
import type { MailSettings } from '../bindings/MailSettings.ts';
import type { MailTransport } from '../bindings/MailTransport.ts';
import type { MailTrouble } from '../bindings/MailTrouble.ts';
import type { SmtpSecurity } from '../bindings/SmtpSecurity.ts';
import { Icon } from '../components/icon.tsx';
import { Button, ErrorNote, Field, Picker, SettingsCard, SkeletonForm, useBusy } from '../components/ui.tsx';
import { WithoutMail } from '../components/without-mail.tsx';
import { currentLanguage, formatDate, formatDateTime, t } from '../i18n/index.ts';
import { translateServer } from '../i18n/server.ts';
import { mailForm, mailPatch, passwordFor, withSecurity, type MailForm } from '../mail.ts';
import { useRemote, useSession } from '../session.tsx';

export function MailCard() {
  const settings = useRemote(() => api.get<MailSettings>('/api/admin/mail'), []);

  if (settings.error && !settings.data) {
    return <ErrorNote message={settings.error} />;
  }

  if (!settings.data) {
    return (
      <SettingsCard title={t('E-mail')}>
        <SkeletonForm fields={3} />
      </SettingsCard>
    );
  }

  return (
    <>
      <MailSettingsForm settings={settings.data} reload={settings.reload} />
      {!settings.data.ready && (
        <SettingsCard title={t('What works differently without mail')} lead={t('Mail is not set up. TeamHub works without it, with these differences:')}>
          <WithoutMail />
        </SettingsCard>
      )}
    </>
  );
}

/** What the administrator can do in Resend about mail that stands still, when the cause says it. */
function resendAdvice({ cause, said }: MailTrouble): string | null {
  switch (cause) {
    case 'key':
      return t('Create a new key in Resend → API Keys, paste it below and save.');
    case 'sender':
      return t('Verify the sender’s domain in Resend → Domains, or change the sender to an address in a domain verified there.');
    case 'connection':
      // The English words of the server of TeamHub for a proxy that is not there or lets nothing through.
      if (said.includes('proxy')) {
        return t('TeamHub reaches Resend through the proxy named in its variable HTTPS_PROXY, HTTP_PROXY or ALL_PROXY. Check the address, the user name and the password there, and that the proxy lets connections to Resend through. Restart TeamHub after a change.');
      }

      return t('Check that the server TeamHub runs on is connected to the internet and that no firewall keeps it from reaching Resend.');
    case 'encryption':
    case 'other':
      return null;
  }
}

/** How servers say that they pass no mail on. Whole phrases: "relay" alone is in the name of many a server. */
const PASSES_NO_MAIL_ON = ['relay access denied', 'relay denied', 'relay not permitted', 'relaying denied', 'unable to relay', 'for relay'];

/**
 * What the administrator can do about an SMTP server that takes no mail, whose stored encryption is
 * `security`. Some causes cover faults with different remedies, which the English words of the server
 * of TeamHub tell apart (`services/mail/smtp.rs`, `outbound.rs`); a test holds these to the sources.
 */
function smtpAdvice({ cause, said }: MailTrouble, security?: SmtpSecurity): string {
  switch (cause) {
    case 'connection':
      if (said.includes('internal network')) {
        return t('A server inside your own network has to be allowed first: name it in TEAM_HUB_ALLOWED_PRIVATE_HOSTS where TeamHub runs, then restart TeamHub.');
      }

      if (said.includes('lookup') || said.includes('leads to no address')) {
        return t('Check how the server’s name is spelled, and that the machine TeamHub runs on can look it up.');
      }

      return t('Check that the mail server is running and that the port goes with the encryption: usually 587 with STARTTLS, 465 with TLS, 25 without encryption. If all of that is right, a firewall may be in the way; some hosting companies block these ports.');
    case 'encryption':
      if (said.includes('certificate')) {
        return t('Enter the server under the name its certificate is for. If your company issued the certificate itself, name the file with its certificate authority in TEAM_HUB_CA where TeamHub runs, then restart TeamHub. One that has expired is renewed on the mail server.');
      }

      return t('Check the encryption together with the port: STARTTLS is usually at 587, TLS at 465. A server that offers neither can be used only without encryption, and so without a password.');
    case 'key':
      // The fields to sign in with are closed until there is encryption.
      if (security === 'none') {
        return t('This server asks for a sign-in, and a password is never sent without encryption. Choose STARTTLS or TLS first, with its port, then enter a user name and a password this server accepts, and save.');
      }

      if (said.includes('offers no sign-in')) {
        return t('Leave the user name empty if this server asks for no sign-in. If it does ask, it may do so at another port, or only in ways TeamHub does not know, such as OAuth.');
      }

      return t('Enter a user name and a password this server accepts, and save. Your provider may want a password made for programs (an app password), or have to allow this kind of sign-in first.');
    case 'sender':
      return t('Change the sender to an address this server accepts, usually that of the user you sign in as, or have whoever runs the server allow this one.');
    case 'other':
      if (PASSES_NO_MAIL_ON.some((words) => said.toLowerCase().includes(words))) {
        return t('This server passes no mail on for TeamHub. If it takes a user name and a password, choose STARTTLS or TLS and enter them. If not, have whoever runs it allow the address TeamHub connects from.');
      }

      return t('That is the mail server’s own answer: whoever runs it can say what it means.');
  }
}

/** Since when mail stands still, why, and what to do about it. */
export function TroubleNote({ trouble, transport, security }: { trouble: MailTrouble; transport: MailTransport; security?: SmtpSecurity }) {
  const advice = transport === 'smtp' ? smtpAdvice(trouble, security) : resendAdvice(trouble);

  return (
    <div className="note note-error" role="alert">
      <Icon name="alert" />
      <span>
        <strong>{t('No mail has gone out since {when}.', { when: formatDateTime(trouble.since) })}</strong>
        <br />
        {translateServer(trouble.said)}
        <br />
        {advice && (
          <>
            {advice}
            <br />
          </>
        )}
        {t('This note goes away once a mail gets through. “Send a test to me” checks it right away.')}
      </span>
    </div>
  );
}

/** The fields of Settings → E-mail: what mail goes out through, its sender, and the settings of the way chosen. */
export function MailFields({ form, settings, onChange }: { form: MailForm; settings: MailSettings; onChange: (form: MailForm) => void }) {
  const ways = [
    { transport: 'resend' as const, name: 'Resend', fits: t('Fits when you have an account at Resend, with your domain verified there.') },
    { transport: 'smtp' as const, name: t('SMTP server'), fits: t('Fits when your company has a mail server, or your mail provider gives you access to one.') },
  ];

  return (
    <>
      <div className="template-choices" role="radiogroup" aria-labelledby="mail-transport">
        <span id="mail-transport" className="field-label">
          {t('How mail goes out')}
        </span>
        {ways.map(({ transport, name, fits }) => (
          <label key={transport} className="template-choice">
            <input type="radio" name="mail-transport" checked={form.transport === transport} onChange={() => onChange({ ...form, transport })} />
            <span>
              <strong>{name}</strong>
              <span className="muted">{fits}</span>
            </span>
          </label>
        ))}
      </div>
      <Field
        label={t('Sender')}
        hint={
          form.transport === 'smtp'
            ? t('An address this server lets you send from, with or without a name; often it has to be that of the user you sign in as. A mail that cannot be delivered comes back to it, and TeamHub does not learn of it.')
            : t('An address in a domain verified in Resend, with or without a name. Without such a domain, Resend only writes to the owner of its account.')
        }
      >
        <input className="input" required value={form.from} onChange={(event) => onChange({ ...form, from: event.target.value })} placeholder="TeamHub <hello@example.com>" />
      </Field>
      {form.transport === 'smtp' ? <SmtpFields form={form} settings={settings} onChange={onChange} /> : <ResendFields form={form} settings={settings} onChange={onChange} />}
    </>
  );
}

function ResendFields({ form, settings, onChange }: { form: MailForm; settings: MailSettings; onChange: (form: MailForm) => void }) {
  return (
    <>
      <Field
        label={t('Resend API key')}
        hint={settings.keyHint ? t('A key ending in {hint} is stored, encrypted. Leave blank to keep it.', { hint: settings.keyHint }) : t('No key is stored. It is kept encrypted and never shown again. A key that may only send is enough.')}
      >
        <input className="input input-mono" type="password" autoComplete="off" value={form.apiKey} onChange={(event) => onChange({ ...form, apiKey: event.target.value })} />
      </Field>
      <Field
        label={t('Resend webhook signing secret')}
        hint={
          settings.webhookHint
            ? t('A secret ending in {hint} is stored, encrypted. Leave blank to keep it.', { hint: settings.webhookHint })
            : t('In Resend → Webhooks, add {url} for the events email.bounced, email.complained, email.suppressed and email.failed, then paste its signing secret (whsec_…) here. A bounce or a spam report then stops notification mail to that address, and a message you send to accounts says how many it did not reach.', { url: settings.webhookUrl })
        }
      >
        <input className="input input-mono" type="password" autoComplete="off" value={form.webhookSecret} onChange={(event) => onChange({ ...form, webhookSecret: event.target.value })} />
      </Field>
    </>
  );
}

function SmtpFields({ form, settings: { smtp: stored }, onChange }: { form: MailForm; settings: MailSettings; onChange: (form: MailForm) => void }) {
  const open = form.security === 'none';
  const password = passwordFor(form, stored);
  const passwordHint = {
    none: stored?.passwordStored ? t('Saving this forgets the stored password.') : undefined,
    new: t('It is kept encrypted and never shown again.'),
    stored: t('A password is stored, encrypted. Leave blank to keep it.'),
    elsewhere: t('The stored password is for {user} at {host}, port {port}, and is sent nowhere else. You changed one of these, so enter the password again.', {
      user: stored?.username ?? '',
      host: stored?.host ?? '',
      port: stored?.port ?? '',
    }),
  }[password];

  return (
    <>
      <Field label={t('Server')} hint={t('A name or an IP address alone. A server inside your own network also has to be named in TEAM_HUB_ALLOWED_PRIVATE_HOSTS where TeamHub runs.')}>
        <input className="input" required autoComplete="off" spellCheck={false} value={form.host} onChange={(event) => onChange({ ...form, host: event.target.value })} placeholder="smtp.example.com" />
      </Field>
      <div className="form-row">
        <Field
          label={t('Encryption')}
          hint={
            open
              ? t('Only for a server that asks for no sign-in: a password is never sent without encryption.')
              : t('Where the server does not offer it, nothing is sent. If your company issued the server’s certificate itself, name the file with its certificate authority in TEAM_HUB_CA.')
          }
        >
          <Picker
            value={form.security}
            label={t('Encryption')}
            options={[
              { value: 'starttls', label: t('STARTTLS (usually port 587)') },
              { value: 'tls', label: t('TLS (usually port 465)') },
              { value: 'none', label: t('No encryption (usually port 25)') },
            ]}
            onChange={(security) => onChange(withSecurity(form, security))}
          />
        </Field>
        <Field label={t('Port')}>
          <input className="input" type="number" required min={1} max={65535} value={form.port} onChange={(event) => onChange({ ...form, port: event.target.value })} />
        </Field>
      </div>
      <div className="form-row">
        <Field label={t('User name')} hint={t('Leave empty when the server asks for no sign-in.')}>
          <input className="input" autoComplete="off" spellCheck={false} disabled={open} value={open ? '' : form.username} onChange={(event) => onChange({ ...form, username: event.target.value })} />
        </Field>
        <Field label={t('Password')} hint={passwordHint}>
          {/* Not "off", which browsers ignore: they would fill in the reader's own password to TeamHub. */}
          <input
            className="input"
            type="password"
            autoComplete="new-password"
            disabled={password === 'none'}
            required={password === 'new' || password === 'elsewhere'}
            value={password === 'none' ? '' : form.password}
            onChange={(event) => onChange({ ...form, password: event.target.value })}
          />
        </Field>
      </div>
    </>
  );
}

function MailSettingsForm({ settings, reload }: { settings: MailSettings; reload: () => Promise<void> }) {
  const { user } = useSession();
  const [form, setForm] = useState(() => mailForm(settings));
  const [busy, run] = useBusy();
  const patch = mailPatch(form, settings);
  const changed = Object.keys(patch).length > 0;
  const smtp = form.transport === 'smtp';

  async function save(): Promise<void> {
    const saved = await api.put<MailSettings>('/api/admin/mail', patch);
    await reload();
    setForm(mailForm(saved));
  }

  async function test(): Promise<void> {
    if (changed) {
      await save();
    }

    // Whether it went or not, the note about mail that stands still changes with it.
    await api.post('/api/admin/mail/test', { language: currentLanguage() }).finally(reload);
  }

  const saveButton = (
    <Button key="save" type="submit" value="save" variant={smtp ? 'default' : 'primary'} disabled={busy || !changed}>
      {t('Save')}
    </Button>
  );
  const testButton = (
    <Button key="test" type="submit" value="test" variant={smtp ? 'primary' : 'default'} disabled={busy || (!settings.ready && !changed)}>
      {changed ? t('Save and send a test to me') : t('Send a test to me')}
    </Button>
  );

  return (
    <SettingsCard title={t('E-mail')} lead={t('Invitations, links to set a password and notifications go out by mail, through Resend or an SMTP server. Whichever you choose, the settings of the other one stay stored.')}>
      <form
        className="form"
        onSubmit={(event) => {
          event.preventDefault();
          const pressed = (event.nativeEvent as SubmitEvent).submitter as HTMLButtonElement | null;
          void (pressed?.value === 'test' ? run(test, t('Sent to {email}', { email: user.email })) : run(save, t('Saved')));
        }}
      >
        {settings.trouble && <TroubleNote trouble={settings.trouble} transport={settings.transport} security={settings.smtp?.security} />}
        <MailFields form={form} settings={settings} onChange={setForm} />
        {settings.baseUrl !== window.location.origin && (
          <div className="note" role="status">
            {t('Links in messages lead to {url}, not to the address you are at. TEAM_HUB_BASE_URL sets it on the server.', { url: settings.baseUrl })}
          </div>
        )}
        <div className="inline-form">
          {/* The first is what the Enter key does. Many more things can be wrong with an SMTP server, so a test comes first there. */}
          {smtp ? [testButton, saveButton] : [saveButton, testButton]}
          {!smtp && settings.keyHint && (
            <Button
              variant="danger"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await api.put('/api/admin/mail', { apiKey: '' });
                  void reload();
                }, t('Key removed'))
              }
            >
              {t('Remove key')}
            </Button>
          )}
        </div>
      </form>
      {settings.suppressed.length > 0 && (
        <>
          <h3 className="settings-subhead">{t('Addresses that get no notification mail')}</h3>
          <table className="table table-plain people-table">
            <tbody>
              {settings.suppressed.map((stopped) => (
                <tr key={stopped.email}>
                  <td>{stopped.email}</td>
                  <td className="muted" title={stopped.detail || undefined}>
                    {stopped.reason === 'complained' ? t('Reported as spam') : t('Bounced')}
                  </td>
                  <td className="muted">{formatDate(stopped.at)}</td>
                  <td className="cell-actions">
                    <Button
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          await api.del(`/api/admin/mail/suppressed/${encodeURIComponent(stopped.email)}`);
                          void reload();
                        }, t('Mail goes to {email} again', { email: stopped.email }))
                      }
                    >
                      {t('Send again')}
                    </Button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </>
      )}
    </SettingsCard>
  );
}
