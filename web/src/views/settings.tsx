import { useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { ApiToken } from '../bindings/ApiToken.ts';
import type { ModuleInfo } from '../bindings/ModuleInfo.ts';
import type { PersonalKeyState } from '../bindings/PersonalKeyState.ts';
import type { ReceivedInvitation } from '../bindings/ReceivedInvitation.ts';
import type { Runner } from '../bindings/Runner.ts';
import { DeleteAccountCard } from '../components/delete-account.tsx';
import { LegalLinks } from '../components/legal.tsx';
import { ServerVersion } from '../components/server-version.tsx';
import { AskButton, Button, Dialog, Field, Picker, SettingsCard, Tabs, Tag, attempt, copyText, toast, useBusy } from '../components/ui.tsx';
import { changeSession } from '../drafts.ts';
import { currentLanguage, formatDate, setLanguage, t, timeAgo } from '../i18n/index.ts';
import { translateServer } from '../i18n/server.ts';
import { useModules } from '../modules.ts';
import { navigate } from '../router.tsx';
import { sharesAgentRuns } from '../runner-guide.ts';
import { useRemote, useSession } from '../session.tsx';
import { ConnectedAppsCard } from './settings-apps.tsx';
import { AtlassianSettings } from './settings-atlassian.tsx';
import { AuditLog } from './settings-audit.tsx';
import { MailCard } from './settings-mail.tsx';
import { FoundForOthersCard, FoundOwnCard } from './settings-founding.tsx';
import { NotificationsCard } from './settings-notifications.tsx';
import { JoinAnotherCard } from './settings-joining.tsx';
import { OrganizationSettings } from './settings-organization.tsx';
import { InstanceAccountsCard, InstanceOrganizationsTab } from './settings-instance.tsx';
import { MessagesCard } from './settings-messages.tsx';
import { LimitsSettings } from './settings-limits.tsx';
import { CompanyAccountCard, SsoReturn, SsoSettings } from './settings-sso.tsx';
import { InstanceStorageTab } from './settings-storage.tsx';

export function SettingsView({ tab }: { tab?: string }) {
  const { boot, user } = useSession();
  const modules = useModules();
  // The organization's owners run it; the instance's administrator runs what is every
  // organization's at once (TEAM-62).
  const owner = user.orgRole === 'owner';
  const operator = user.role === 'admin';
  const moduleTabs = modules.flatMap((module) => module.settings ?? []).filter((entry) => owner || !entry.adminOnly || (operator && entry.operator));
  const tabs = [
    { id: 'profile', label: t('Profile') },
    { id: 'notifications', label: t('Notifications') },
    { id: 'tokens', label: t('API tokens') },
    { id: 'keys', label: t('My keys') },
    { id: 'organization', label: t('Organization') },
    // Who changed what in the organization (TEAM-63): its owners', and the operator's.
    ...(owner || operator ? [{ id: 'audit', label: t('Audit log') }] : []),
    ...(operator
      ? [
          { id: 'organizations', label: t('Organizations') },
          { id: 'mail', label: t('E-mail') },
          { id: 'modules', label: t('Modules') },
          { id: 'storage', label: t('Storage') },
          // What costs: the instance's limits and each organization's (its AI, its modules).
          { id: 'limits', label: t('Limits') },
        ]
      : []),
    ...(owner && boot.sso ? [{ id: 'sso', label: t('Single sign-on') }] : []),
    // The organization's connection is its owners'; the app it goes through, the operator's.
    ...(owner || operator ? [{ id: 'atlassian', label: 'Atlassian' }] : []),
    ...moduleTabs.map((entry) => ({ id: entry.id, label: entry.label() })),
  ];
  // The organization's page was its owners' "People" tab before it was everybody's: the links
  // sent in mail until then still lead to it.
  const wanted = tab === 'users' ? 'organization' : tab;
  const active = tabs.some((candidate) => candidate.id === wanted) ? (wanted as string) : 'profile';

  return (
    <div className="view view-narrow">
      <header className="view-head">
        <div>
          <h1>{t('Settings')}</h1>
        </div>
      </header>
      <Tabs tabs={tabs} active={active} onChange={(id) => navigate(`/settings/${id}`)} />
      <div className="settings-body">
        {active === 'profile' &&
          (wanted === 'sso' && boot.sso ? (
            <SsoReturn>
              <Profile />
            </SsoReturn>
          ) : (
            <Profile />
          ))}
        {active === 'notifications' && <NotificationsCard />}
        {active === 'tokens' && (
          <>
            <Tokens />
            <ConnectedAppsCard />
          </>
        )}
        {active === 'keys' && <Keys />}
        {active === 'organization' && <OrganizationSettings />}
        {active === 'audit' && (owner || operator) && <AuditLog />}
        {active === 'organizations' && operator && (
          <>
            <InstanceOrganizationsTab />
            <FoundForOthersCard />
            <InstanceAccountsCard />
            <MessagesCard />
          </>
        )}
        {active === 'mail' && operator && <MailCard />}
        {active === 'modules' && operator && <Modules />}
        {active === 'storage' && operator && <InstanceStorageTab />}
        {active === 'limits' && operator && <LimitsSettings />}
        {active === 'sso' && <SsoSettings />}
        {active === 'atlassian' && (owner || operator) && <AtlassianSettings />}
        {moduleTabs.find((entry) => entry.id === active)?.render()}
      </div>
      <LegalLinks />
      <ServerVersion />
    </div>
  );
}

function Profile() {
  const { boot, user, refresh } = useSession();
  const modules = useModules();
  const [form, setForm] = useState({ name: user.name, email: user.email });
  const [password, setPassword] = useState('');
  const [currentPassword, setCurrentPassword] = useState('');
  const [busy, run] = useBusy();

  const [emailPassword, setEmailPassword] = useState('');
  // A new address needs the password, like a new password does: a session left open somewhere
  // must not be enough to take the account.
  const movesAddress = form.email.trim().toLowerCase() !== user.email.toLowerCase();

  function save(event: FormEvent): void {
    event.preventDefault();
    void run(async () => {
      await api.patch(`/api/users/${user.id}`, movesAddress ? { ...form, currentPassword: emailPassword } : form);
      setEmailPassword('');
      await refresh();
    }, t('Saved'));
  }

  return (
    <>
      <ReceivedInvitations />
      <SettingsCard title={t('Your account')}>
        <form className="form" onSubmit={save}>
          <div className="form-row">
            <Field label={t('Name')}>
              <input className="input" required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} />
            </Field>
            <Field label={t('E-mail')}>
              <input className="input" type="email" required value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} />
            </Field>
          </div>
          {movesAddress && (
            <Field label={t('Current password')} hint={t('Needed to change the address. Other sessions end once it is changed.')}>
              <input className="input" type="password" required autoComplete="current-password" value={emailPassword} onChange={(event) => setEmailPassword(event.target.value)} />
            </Field>
          )}
          <div>
            <Button variant="primary" type="submit" disabled={busy}>
              {t('Save')}
            </Button>
          </div>
        </form>
      </SettingsCard>
      {modules.map((module) => {
        const Card = module.profile;

        return Card ? <Card key={module.id} /> : null;
      })}
      <SettingsCard title={t('Password')}>
        <form
          className="inline-form"
          onSubmit={(event) => {
            event.preventDefault();
            void run(() => api.patch(`/api/users/${user.id}`, { password, currentPassword }), t('Password changed')).then(() => {
              setPassword('');
              setCurrentPassword('');
            });
          }}
        >
          <input className="input" type="password" placeholder={t('Current password')} autoComplete="current-password" value={currentPassword} onChange={(event) => setCurrentPassword(event.target.value)} />
          <input className="input" type="password" minLength={8} placeholder={t('New password')} autoComplete="new-password" value={password} onChange={(event) => setPassword(event.target.value)} />
          <Button type="submit" disabled={busy || password.length < 8 || !currentPassword}>
            {t('Change password')}
          </Button>
        </form>
      </SettingsCard>
      {boot.sso && <CompanyAccountCard />}
      <SettingsCard title={t('Language')}>
        <Picker
          value={currentLanguage()}
          onChange={setLanguage}
          options={[
            { value: 'en', label: 'English' },
            { value: 'pl', label: 'Polski' },
          ]}
        />
      </SettingsCard>
      <JoinAnotherCard />
      {/* The administrator founds one on the Organizations tab, for others too. */}
      {boot.newOrgQuotaBytes !== undefined && user.role !== 'admin' && <FoundOwnCard />}
      <SettingsCard
        title={t('Leave the organization')}
        lead={t('You stop being one of its people: its projects, tokens and runners are no longer yours. Your account stays, and the issues you worked on keep your name. Without another organization you cannot sign in until one takes you in.')}
      >
        <div>
          <Button
            variant="danger"
            disabled={busy}
            onClick={() => {
              if (window.confirm(t('Leave this organization?'))) {
                void run(async () => {
                  if (await changeSession(() => api.post('/api/org/leave', {}))) {
                    // The session now acts in another organization, or has ended: the whole page,
                    // its live stream too, starts again there.
                    window.location.assign('/');
                  }
                });
              }
            }}
          >
            {t('Leave the organization')}
          </Button>
        </div>
      </SettingsCard>
      <DeleteAccountCard />
    </>
  );
}

/** Invitations into other organizations, which the person accepts or turns down here. */
function ReceivedInvitations() {
  const invitations = useRemote(() => api.get<ReceivedInvitation[]>('/api/me/invitations'), []);
  const [busy, run] = useBusy();

  if (!invitations.data || invitations.data.length === 0) {
    return null;
  }

  return (
    <SettingsCard title={t('Invitations')} lead={t('Organizations that invite you. Accepting adds you to one; your account, password and other organizations stay as they are.')}>
      <table className="table table-plain">
        <tbody>
          {invitations.data.map((invitation) => (
            <tr key={invitation.orgId}>
              <td>
                <strong>{invitation.organization}</strong>
                <br />
                <span className="muted">
                  {invitation.invitedBy ? t('from {name}', { name: invitation.invitedBy }) : ''} {timeAgo(invitation.sentAt)} · {t('until {date}', { date: formatDate(invitation.expiresAt) })}
                </span>
              </td>
              <td className="cell-actions">
                <Button
                  size="sm"
                  variant="primary"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      if (await changeSession(() => api.post(`/api/me/invitations/${invitation.orgId}/accept`, {}))) {
                        // This browser acts in the organization it joined from now on.
                        window.location.assign('/');
                      }
                    })
                  }
                >
                  {t('Accept')}
                </Button>
                <Button
                  size="sm"
                  disabled={busy}
                  onClick={() =>
                    void run(async () => {
                      await api.del(`/api/me/invitations/${invitation.orgId}`);
                      invitations.reload();
                    })
                  }
                >
                  {t('Decline')}
                </Button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </SettingsCard>
  );
}

/**
 * The person's own keys (`docs/runners.md`): one model key per provider, of which a shared
 * runner is handed the one of the run's provider. A value goes in and never comes back; the
 * page sees only that it is set.
 */
function Keys() {
  const keys = useRemote(() => api.get<PersonalKeyState[]>('/api/me/keys'), []);
  const runners = useRemote(() => api.get<Runner[]>('/api/runners'), []);

  return (
    <SettingsCard
      title={t('My keys')}
      lead={t('A shared runner belongs to the team and has no model key of its own: it works on your agent runs with yours, so they are billed to you. You need a key only for the providers you use: a run takes the key of its own provider, and only that key leaves the server, to the shared runner that has taken your work. The runner reaches GitHub through the team’s GitHub App, for the repository of your work alone. Your keys are stored encrypted and are never shown again. The desktop app does not need them.')}
    >
      {keys.error && <p className="muted">{keys.error}</p>}
      {keys.data?.length === 0 && <p className="muted">{t('No module that is switched on uses personal keys.')}</p>}
      {runners.data && !runners.data.some((runner) => runner.online && sharesAgentRuns(runner)) && (
        <p className="note">{t('No shared runner takes agent runs in this organization now, so nothing here uses these keys. They belong to your account: a shared runner in another organization of yours may still use them.')}</p>
      )}
      {keys.data?.map((key) => (
        <KeyRow key={key.name} state={key} onChanged={() => void keys.reload()} />
      ))}
    </SettingsCard>
  );
}

function KeyRow({ state, onChanged }: { state: PersonalKeyState; onChanged: () => void }) {
  const [value, setValue] = useState('');
  const [busy, run] = useBusy();
  const path = `/api/me/keys/${state.name}`;

  return (
    <div className="key-row">
      <div className="key-row-head">
        <strong>{translateServer(state.label)}</strong>
        {state.set ? (
          <Tag tone="green">
            {t('set')} <code>{state.tail}</code>
          </Tag>
        ) : (
          <Tag>{t('not set')}</Tag>
        )}
        {state.set && state.updatedAt && <span className="muted">{t('changed {when}', { when: timeAgo(state.updatedAt) })}</span>}
      </div>
      <p className="muted">{translateServer(state.hint)}</p>
      <form
        className="inline-form"
        onSubmit={(event) => {
          event.preventDefault();
          void run(() => api.put(path, { value }), t('Key saved')).then(() => {
            setValue('');
            onChanged();
          });
        }}
      >
        <input
          className="input input-mono"
          type="password"
          autoComplete="off"
          aria-label={translateServer(state.label)}
          placeholder={state.set ? t('Paste a new value to replace it') : t('Paste the key')}
          value={value}
          onChange={(event) => setValue(event.target.value)}
        />
        <Button type="submit" icon="key" disabled={busy || !value.trim()}>
          {state.set ? t('Replace') : t('Save')}
        </Button>
        {state.set && (
          <AskButton
            variant="ghost"
            icon="trash"
            disabled={busy}
            question={{
              title: t('Remove the key “{name}”?', { name: translateServer(state.label) }),
              body: t('Shared runners can no longer do your agent runs with it. You can paste a new one at any time.'),
              confirm: t('Remove'),
            }}
            onConfirm={async () => {
              await api.del(path);
              toast(t('Key removed'));
              onChanged();
            }}
          >
            {t('Remove')}
          </AskButton>
        )}
      </form>
    </div>
  );
}

function Tokens() {
  const tokens = useRemote(() => api.get<ApiToken[]>('/api/me/tokens'), []);
  const [name, setName] = useState('');
  const [fresh, setFresh] = useState<string | null>(null);
  const [busy, run] = useBusy();

  return (
    <SettingsCard title={t('API tokens')} lead={t('A token acts as you, with your permissions: for scripts, CI and AI agents. Send it as “Authorization: Bearer …”.')}>
      <table className="table table-plain">
        <tbody>
          {tokens.data?.map((token) => (
            <tr key={token.id}>
              <td>
                <strong>{token.name}</strong>
              </td>
              <td>
                <code>{token.hint}</code>
              </td>
              <td className="muted">
                {t('created {when}', { when: formatDate(token.createdAt) })}
                {token.lastUsedAt ? ` · ${t('last used {when}', { when: timeAgo(token.lastUsedAt) })}` : ` · ${t('never used')}`}
              </td>
              <td className="cell-actions">
                <AskButton
                  size="sm"
                  variant="ghost"
                  icon="trash"
                  aria-label={t('Revoke')}
                  question={{ title: t('Revoke the token “{name}”?', { name: token.name }), body: t('Whatever uses it loses access at once. This cannot be undone.'), confirm: t('Revoke') }}
                  onConfirm={async () => {
                    await api.del(`/api/me/tokens/${token.id}`);
                    toast(t('Token revoked'));
                    void tokens.reload();
                  }}
                />
              </td>
            </tr>
          ))}
          {tokens.data?.length === 0 && (
            <tr>
              <td className="muted">{t('No tokens yet.')}</td>
            </tr>
          )}
        </tbody>
      </table>
      <form
        className="inline-form"
        onSubmit={(event) => {
          event.preventDefault();
          void run(async () => {
            const created = await api.post<{ token: string }>('/api/me/tokens', { name });
            setFresh(created.token);
            setName('');
            await tokens.reload();
          });
        }}
      >
        <input className="input" placeholder={t('What is it for? e.g. “CI”')} value={name} onChange={(event) => setName(event.target.value)} />
        <Button type="submit" icon="key" disabled={busy || !name.trim()}>
          {t('Create token')}
        </Button>
      </form>
      {fresh && (
        <Dialog
          title={t('Your new token')}
          onClose={() => setFresh(null)}
          footer={
            <>
              <Button icon="copy" onClick={() => void copyText(fresh)}>
                {t('Copy')}
              </Button>
              <Button variant="primary" onClick={() => setFresh(null)}>
                {t('Done')}
              </Button>
            </>
          }
        >
          <div className="form">
            <p>{t('Copy it now. It is shown only this once; afterwards only its last characters are visible.')}</p>
            <code className="code-block">{fresh}</code>
          </div>
        </Dialog>
      )}
    </SettingsCard>
  );
}

function Modules() {
  const { boot, refresh } = useSession();

  async function toggle(module: ModuleInfo): Promise<void> {
    await attempt(() => api.put(`/api/admin/modules/${module.id}`, { enabled: !module.enabled }));
    await refresh();
    toast(module.enabled ? t('{name} switched off', { name: translateServer(module.name) }) : t('{name} switched on', { name: translateServer(module.name) }));
  }

  return (
    <SettingsCard title={t('Modules')} lead={t('Everything beyond the tracker itself is a module. A module that is off keeps its data but shows nothing and receives nothing.')}>
      <div className="module-list">
        {boot.modules.map((module) => (
          <div key={module.id} className="module-row">
            <div>
              <strong>{translateServer(module.name)}</strong>
              {module.dependsOn.length > 0 && (
                <span className="muted">
                  {' '}
                  · {t('needs')} {module.dependsOn.join(', ')}
                </span>
              )}
              <p className="muted">{translateServer(module.description)}</p>
            </div>
            <label className="switch">
              <input type="checkbox" checked={module.enabled} onChange={() => void toggle(module)} aria-label={translateServer(module.name)} />
              <span />
            </label>
          </div>
        ))}
      </div>
    </SettingsCard>
  );
}
