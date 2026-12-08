import { useState } from 'react';

import { api } from '../api.ts';
import type { MailSettings } from '../bindings/MailSettings.ts';
import { Button, ErrorNote, Field, SettingsCard, SkeletonForm, useBusy } from '../components/ui.tsx';
import { currentLanguage, formatDate, t } from '../i18n/index.ts';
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

  return <MailForm settings={settings.data} reload={settings.reload} />;
}

function MailForm({ settings, reload }: { settings: MailSettings; reload: () => void }) {
  const { user } = useSession();
  const [form, setForm] = useState({ from: settings.from, apiKey: '', webhookSecret: '' });
  const [busy, run] = useBusy();
  const changed = form.from.trim() !== settings.from || form.apiKey.trim() !== '' || form.webhookSecret.trim() !== '';

  async function save(): Promise<void> {
    await api.put('/api/admin/mail', {
      from: form.from,
      ...(form.apiKey.trim() ? { apiKey: form.apiKey } : {}),
      ...(form.webhookSecret.trim() ? { webhookSecret: form.webhookSecret } : {}),
    });
    setForm({ ...form, apiKey: '', webhookSecret: '' });
    reload();
  }

  return (
    <SettingsCard title={t('E-mail')} lead={t('Invitations and notification mail are sent through Resend. The sender’s domain has to be verified there; without one, Resend only writes to the owner of its account.')}>
      <form
        className="form"
        onSubmit={(event) => {
          event.preventDefault();
          void run(save, t('Saved'));
        }}
      >
        <Field label={t('Sender')} hint={t('An address in a domain verified in Resend, with or without a name.')}>
          <input className="input" value={form.from} onChange={(event) => setForm({ ...form, from: event.target.value })} placeholder="TeamHub <hello@example.com>" />
        </Field>
        <Field
          label={t('Resend API key')}
          hint={settings.keyHint ? t('A key ending in {hint} is stored, encrypted. Leave blank to keep it.', { hint: settings.keyHint }) : t('No key is stored. It is kept encrypted and never shown again. A key that may only send is enough.')}
        >
          <input className="input input-mono" type="password" autoComplete="off" value={form.apiKey} onChange={(event) => setForm({ ...form, apiKey: event.target.value })} />
        </Field>
        <Field
          label={t('Resend webhook signing secret')}
          hint={
            settings.webhookHint
              ? t('A secret ending in {hint} is stored, encrypted. Leave blank to keep it.', { hint: settings.webhookHint })
              : t('In Resend → Webhooks, add {url} for the events email.bounced and email.complained, then paste its signing secret (whsec_…) here. A bounce or a spam report then stops notification mail to that address.', { url: settings.webhookUrl })
          }
        >
          <input className="input input-mono" type="password" autoComplete="off" value={form.webhookSecret} onChange={(event) => setForm({ ...form, webhookSecret: event.target.value })} />
        </Field>
        {settings.baseUrl !== window.location.origin && (
          <div className="note" role="status">
            {t('Links in messages lead to {url}, not to the address you are at. TEAM_HUB_BASE_URL sets it on the server.', { url: settings.baseUrl })}
          </div>
        )}
        <div className="inline-form">
          <Button variant="primary" type="submit" disabled={busy || !changed}>
            {t('Save')}
          </Button>
          <Button
            disabled={busy || (!settings.ready && !changed)}
            onClick={() =>
              void run(async () => {
                if (changed) {
                  await save();
                }

                await api.post('/api/admin/mail/test', { language: currentLanguage() });
              }, t('Sent to {email}', { email: user.email }))
            }
          >
            {t('Send a test to me')}
          </Button>
          {settings.keyHint && (
            <Button
              variant="danger"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await api.put('/api/admin/mail', { apiKey: '' });
                  reload();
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
          <table className="table table-plain">
            <tbody>
              {settings.suppressed.map((stopped) => (
                <tr key={stopped.email}>
                  <td>{stopped.email}</td>
                  <td className="muted" title={stopped.detail || undefined}>
                    {stopped.reason === 'complained' ? t('Reported as spam') : t('Bounced')}
                  </td>
                  <td className="muted">{formatDate(stopped.at)}</td>
                  <td>
                    <Button
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          await api.del(`/api/admin/mail/suppressed/${encodeURIComponent(stopped.email)}`);
                          reload();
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
