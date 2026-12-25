import { api } from '../api.ts';
import type { Delivery } from '../bindings/Delivery.ts';
import type { MailPreferences } from '../bindings/MailPreferences.ts';
import { ErrorNote, Picker, SettingsCard, SkeletonRows, attempt, type Option } from '../components/ui.tsx';
import { t } from '../i18n/index.ts';
import { useRemote } from '../session.tsx';

/** The kinds of news mailed at once, in the order they are shown. */
const KINDS: { kind: string; label: string; hint: string }[] = [
  { kind: 'assigned', label: 'An issue is assigned to me', hint: 'Whoever assigns it is named in the mail.' },
  { kind: 'mention', label: 'Somebody mentions me', hint: 'In a comment, quoted, or in an issue’s description.' },
  { kind: 'agent', label: 'The agent asks, waits for my decision or has finished', hint: 'About the agent runs you asked for.' },
  {
    kind: 'watching',
    label: 'Changes in issues I watch or reported',
    hint: 'Comments and status changes; a few minutes of changes to one issue come in one mail.',
  },
];

/**
 * Which news a person gets by e-mail. Mail goes in the language this browser shows; links in
 * each mail open the issue and stop that kind of mail.
 */
export function NotificationsCard() {
  const preferences = useRemote(() => api.get<MailPreferences>('/api/me/mail'), []);

  if (preferences.error && !preferences.data) {
    return <ErrorNote message={preferences.error} />;
  }

  if (!preferences.data) {
    return (
      <SettingsCard title={t('E-mail notifications')}>
        <SkeletonRows rows={KINDS.length} />
      </SettingsCard>
    );
  }

  const kinds = preferences.data.kinds;
  const save = (kind: string, delivery: Delivery) =>
    void attempt(() => api.patch('/api/me/mail', { kinds: { [kind]: delivery } }), t('Saved')).then(() => preferences.reload());

  return (
    <SettingsCard
      title={t('E-mail notifications')}
      lead={t('The app tells you about all of this anyway; here you choose what also comes by e-mail. Mail is written in the language this browser shows.')}
    >
      {!preferences.data.ready && <p className="muted settings-lead">{t('This instance cannot send e-mail yet: an administrator sets that up in Settings → E-mail.')}</p>}
      <p className="muted settings-lead">{t('The daily summary comes at 8:00 in the time zone of the schedule, with what you have not read in the app yet.')}</p>
      <div className="form">
        {KINDS.map(({ kind, label, hint }) => {
          const current = kinds[kind] ?? 'now';
          const options: Option<Delivery>[] = [
            { value: 'now', label: t('At once') },
            { value: 'digest', label: t('In the daily summary') },
            { value: 'off', label: t('Never') },
          ];

          return (
            <div key={kind} className="form-row notification-row">
              <div>
                <strong>{t(label)}</strong>
                <p className="muted">{t(hint)}</p>
              </div>
              <Picker value={current} options={options} onChange={(delivery) => save(kind, delivery)} label={t(label)} />
            </div>
          );
        })}
      </div>
    </SettingsCard>
  );
}
