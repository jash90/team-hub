import { api } from '../api.ts';
import type { AgentInfo } from '../bindings/AgentInfo.ts';
import type { ConnectedApp } from '../bindings/ConnectedApp.ts';
import { AskButton, Button, SettingsCard, copyText, toast } from '../components/ui.tsx';
import { formatDate, t, timeAgo } from '../i18n/index.ts';
import { useRemote } from '../session.tsx';

/**
 * The apps the person connected through OAuth (TEAM-83, `docs/oauth.md`), such as ChatGPT or
 * Claude.ai, with the address to connect another; each acts as them until disconnected.
 */
export function ConnectedAppsCard() {
  const apps = useRemote(() => api.get<ConnectedApp[]>('/api/me/apps'), []);
  // Only when the agents module, which has the MCP endpoint, is on.
  const info = useRemote(() => api.get<AgentInfo>('/api/m/agents/info'), []);

  return (
    <SettingsCard
      title={t('Connected apps')}
      lead={t('Apps such as ChatGPT or Claude.ai connect to the MCP server without a token: add the address below as a custom MCP server with OAuth, then say yes here. Each acts as you in this organization until you disconnect it.')}
    >
      {info.data && (
        <div className="inline-form">
          <code className="code-block">{info.data.endpoint}</code>
          <Button icon="copy" onClick={() => void copyText(info.data?.endpoint ?? '')}>
            {t('Copy')}
          </Button>
        </div>
      )}
      <table className="table table-plain settings-rows">
        <tbody>
          {apps.data?.map((app) => (
            <tr key={app.id}>
              <td>
                <strong>{app.name}</strong>
              </td>
              <td className="muted">{app.redirectHost}</td>
              <td className="muted">
                {t('connected {when}', { when: formatDate(app.createdAt) })}
                {app.lastUsedAt ? ` · ${t('last used {when}', { when: timeAgo(app.lastUsedAt) })}` : ` · ${t('never used')}`}
              </td>
              <td className="cell-actions">
                <AskButton
                  size="sm"
                  variant="ghost"
                  icon="trash"
                  aria-label={t('Disconnect')}
                  question={{ title: t('Disconnect {name}?', { name: app.name }), body: t('It can no longer act as you, until you connect it again.'), confirm: t('Disconnect') }}
                  onConfirm={async () => {
                    await api.del(`/api/me/apps/${app.id}`);
                    toast(t('App disconnected'));
                    void apps.reload();
                  }}
                />
              </td>
            </tr>
          ))}
          {apps.data?.length === 0 && (
            <tr>
              <td colSpan={4} className="muted">
                {t('No apps connected yet.')}
              </td>
            </tr>
          )}
        </tbody>
      </table>
    </SettingsCard>
  );
}
