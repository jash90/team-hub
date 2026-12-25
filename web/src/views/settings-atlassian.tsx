import { useEffect, useState, type ReactNode } from 'react';

import { api } from '../api.ts';
import type { AtlassianApp } from '../bindings/AtlassianApp.ts';
import type { AtlassianConnection } from '../bindings/AtlassianConnection.ts';
import type { AtlassianSite } from '../bindings/AtlassianSite.ts';
import { Icon } from '../components/icon.tsx';
import { Button, ErrorNote, Field, SettingsCard, SkeletonCard, SkeletonForm, Tag, copyText, useBusy } from '../components/ui.tsx';
import { t, timeAgo } from '../i18n/index.ts';
import { navigate } from '../router.tsx';
import { useRemote, useSession } from '../session.tsx';

/** Atlassian Cloud (TEAM-56): the organization's connection, which its owners make, and the
 * instance's OAuth app it goes through, which the instance's administrator sets up. */
export function AtlassianSettings() {
  const { user } = useSession();

  return (
    <>
      {user.orgRole === 'owner' && <ConnectionCard />}
      {user.role === 'admin' && <AppCard />}
    </>
  );
}

/** What the server's code for a failed return from Atlassian means. Only these codes are shown:
 * the address is anybody's to write, so it never chooses the words. */
export function returnError(code: string | null): string | null {
  switch (code) {
    case 'state':
      return t('This connection did not start here, or took too long; connect again.');
    case 'organization':
      return t('This connection was started in another organization; switch back to it and connect again.');
    case 'declined':
      return t('The access was not granted on Atlassian.');
    case 'unreachable':
      return t('Atlassian cannot be reached; try again later.');
    case 'no-site':
      return t('The Atlassian account reaches no site this app may use; ask a site administrator to grant it access.');
    case 'signed-out':
      return t('Sign in to TeamHub, then connect to Atlassian again.');
    case 'failed':
      return t('Connecting to Atlassian did not work; connect again.');
    default:
      return null;
  }
}

/** What Atlassian's return to this page said, read from the address it came back to. */
export function ReturnNote({ returned }: { returned: string }) {
  const search = new URLSearchParams(returned);
  const error = returnError(search.get('error'));

  if (error) {
    return <ErrorNote message={error} />;
  }

  const outcome = search.get('atlassian');
  const text = outcome === 'connected' ? t('The organization is connected to Atlassian.') : outcome === 'choose' ? t('The access reaches several sites. Choose the one this organization works in.') : null;

  return text ? (
    <div className="note" role="status">
      <Icon name="info" />
      <span>{text}</span>
    </div>
  ) : null;
}

export function problemText(connection: AtlassianConnection): string {
  if (connection.problem === 'expired') {
    return t('The access ran out and Atlassian gave nothing to renew it with.');
  }

  return connection.problemDetail ? t('Atlassian no longer renews the access: {detail}', { detail: connection.problemDetail }) : t('Atlassian no longer renews the access.');
}

const LEAD =
  'One connection for Jira and Confluence: an owner gives consent on Atlassian, for one site. Once it is connected, imports, syncs and changes sent to Jira Cloud and Confluence Cloud go through it; the address and API token in the Jira and Confluence settings serve only until then, while the connection lacks a permission the app now needs, and for Server and Data Center.';

function ConnectionCard() {
  const connection = useRemote(() => api.get<AtlassianConnection>('/api/atlassian'), []);
  // Read once: the note answers the trip to Atlassian, and the next action replaces it.
  const [returned, setReturned] = useState(() => window.location.search);
  const [redirecting, setRedirecting] = useState(false);
  const [busy, run] = useBusy();

  useEffect(() => {
    if (window.location.search) {
      navigate(window.location.pathname, { replace: true });
    }
  }, []);

  if (!connection.data) {
    return connection.error ? (
      <ErrorNote message={connection.error} />
    ) : (
      <SettingsCard title={t('Atlassian Cloud')} lead={t(LEAD)}>
        <SkeletonForm fields={1} />
      </SettingsCard>
    );
  }

  return (
    <ConnectionView
      data={connection.data}
      returned={returned}
      busy={busy || redirecting}
      onConnect={() =>
        void run(async () => {
          const started = await api.post<{ url: string }>('/api/atlassian/connect', {});
          setRedirecting(true);
          window.location.assign(started.url);
        })
      }
      onDisconnect={() => {
        if (window.confirm(t('Disconnect this organization from Atlassian? Its tokens are forgotten; connecting again needs an owner’s consent.'))) {
          void run(async () => {
            connection.set(await api.del<AtlassianConnection>('/api/atlassian'));
            setReturned('');
          }, t('Disconnected from Atlassian'));
        }
      }}
      onChoose={(site) =>
        void run(async () => {
          connection.set(await api.put<AtlassianConnection>('/api/atlassian/site', { cloudId: site.cloudId }));
          setReturned('');
        }, t('Connected to {site}', { site: site.name }))
      }
    />
  );
}

/** The organization's connection as its owners see it, with what they can do about it. */
export function ConnectionView({
  data,
  returned,
  busy,
  onConnect,
  onDisconnect,
  onChoose,
}: {
  data: AtlassianConnection;
  returned: string;
  busy: boolean;
  onConnect: () => void;
  onDisconnect: () => void;
  onChoose: (site: AtlassianSite) => void;
}) {
  return (
    <SettingsCard title={t('Atlassian Cloud')} lead={t(LEAD)}>
      <div className="form">
        <ReturnNote returned={returned} />
        {!data.appReady && <p className="muted">{t('The administrator of this instance has not set up the Atlassian app yet.')}</p>}
        {data.site && (
          <div>
            <strong>{data.site.name}</strong>{' '}
            <a href={data.site.url} target="_blank" rel="noreferrer">
              {data.site.url}
            </a>{' '}
            {data.state === 'connected' ? <Tag tone="green">{t('connected')}</Tag> : data.state === 'broken' ? <Tag tone="red">{t('needs reconnecting')}</Tag> : null}
            {data.connectedBy && <div className="muted">{t('Connected by {name} {when}', { name: data.connectedBy, when: timeAgo(data.connectedAt) })}</div>}
          </div>
        )}
        {data.state === 'broken' && (
          <div className="note" role="alert">
            <Icon name="info" />
            <span>
              {problemText(data)} {t('Connect again to go on.')}
            </span>
          </div>
        )}
        {data.state === 'choosing' && (
          <table className="table table-plain people-table">
            <tbody>
              {data.sites.map((site) => (
                <tr key={site.cloudId}>
                  <td>
                    <strong>{site.name}</strong> <span className="muted">{site.url}</span>
                  </td>
                  <td className="cell-actions">
                    <Button size="sm" variant="primary" disabled={busy} onClick={() => onChoose(site)}>
                      {t('Use this site')}
                    </Button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        <div className="inline-form">
          {data.state === 'none' ? (
            <Button variant="primary" disabled={busy || !data.appReady} onClick={onConnect}>
              {t('Connect to Atlassian')}
            </Button>
          ) : (
            <>
              <Button variant={data.state === 'broken' ? 'primary' : 'default'} disabled={busy || !data.appReady} onClick={onConnect}>
                {t('Connect again')}
              </Button>
              <Button variant="danger" disabled={busy} onClick={onDisconnect}>
                {t('Disconnect')}
              </Button>
            </>
          )}
        </div>
      </div>
    </SettingsCard>
  );
}

/** The instance's OAuth app at Atlassian: its client id and secret, entered once. */
function AppCard() {
  const settings = useRemote(() => api.get<AtlassianApp>('/api/admin/atlassian'), []);

  if (!settings.data) {
    return settings.error ? <ErrorNote message={settings.error} /> : <SkeletonCard lines={3} />;
  }

  return <AppForm settings={settings.data} reload={settings.reload} />;
}

function AppForm({ settings, reload }: { settings: AtlassianApp; reload: () => Promise<void> }) {
  const [form, setForm] = useState({ clientId: settings.clientId, clientSecret: '' });
  const [busy, run] = useBusy();
  const changed = form.clientId.trim() !== settings.clientId || form.clientSecret.trim() !== '';

  return (
    <SettingsCard
      title={t('Atlassian app')}
      lead={t('Every organization of this instance connects to Atlassian Cloud through one OAuth 2.0 (3LO) app, made in Atlassian’s developer console. Its owners then connect their own site.')}
    >
      <form
        className="form"
        onSubmit={(event) => {
          event.preventDefault();
          void run(async () => {
            await api.put('/api/admin/atlassian', { clientId: form.clientId, ...(form.clientSecret.trim() ? { clientSecret: form.clientSecret } : {}) });
            setForm({ ...form, clientSecret: '' });
            await reload();
          }, t('Saved'));
        }}
      >
        <Field label={t('Callback URL')} hint={t('Enter it as the app’s callback URL under Authorization → OAuth 2.0 (3LO).')}>
          <div className="inline-form">
            <code>{breakableUrl(settings.callbackUrl)}</code>
            <Button size="sm" onClick={() => void copyText(settings.callbackUrl)}>
              {t('Copy')}
            </Button>
          </div>
        </Field>
        <Field label={t('Permissions')} hint={t('Grant the app these scopes under Permissions, for Jira and for Confluence.')}>
          <code className="muted">{settings.scopes.join(' ')}</code>
        </Field>
        <Field label={t('Client ID')}>
          <input className="input input-mono" autoComplete="off" value={form.clientId} onChange={(event) => setForm({ ...form, clientId: event.target.value })} />
        </Field>
        <Field
          label={t('Secret')}
          hint={settings.secretHint ? t('A secret ending in {hint} is stored, encrypted. Leave blank to keep it.', { hint: settings.secretHint }) : t('No secret is stored. It is kept encrypted and never shown again.')}
        >
          <input className="input input-mono" type="password" autoComplete="off" value={form.clientSecret} onChange={(event) => setForm({ ...form, clientSecret: event.target.value })} />
        </Field>
        <div className="inline-form">
          <Button variant="primary" type="submit" disabled={busy || !changed}>
            {t('Save')}
          </Button>
          {settings.secretHint && (
            <Button
              variant="danger"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await api.put('/api/admin/atlassian', { clientSecret: '' });
                  await reload();
                }, t('Secret removed'))
              }
            >
              {t('Remove secret')}
            </Button>
          )}
        </div>
      </form>
    </SettingsCard>
  );
}

/** An address that may break after its slashes and separators, never inside a word; copying it gives the address unchanged. */
function breakableUrl(url: string): ReactNode[] {
  return url.split(/(?<=[/?&=])(?!\/)/).flatMap((part, index) => (index === 0 ? [part] : [<wbr key={index} />, part]));
}
