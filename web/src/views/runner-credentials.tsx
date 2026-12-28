import { useState } from 'react';

import { api } from '../api.ts';
import type { RunnerCredential } from '../bindings/RunnerCredential.ts';
import { AskButton, Button, Dialog, ErrorNote, Field, SkeletonRows, Tag, copyText, toast, useBusy } from '../components/ui.tsx';
import { formatDate, t, timeAgo } from '../i18n/index.ts';
import { useRemote, useSession } from '../session.tsx';

/**
 * What the organization's shared runners sign in with instead of a person's API token (TEAM-221): for
 * its owners, and for the instance's administrator, who alone decides which take agent runs.
 */
export function RunnerCredentials() {
  const { user } = useSession();
  const credentials = useRemote(() => api.get<RunnerCredential[]>('/api/runner-credentials'), []);

  return (
    <section className="runner-group runner-credentials">
      <h2>{t('Runner credentials')}</h2>
      <p className="muted">
        {t('With a credential a shared runner signs in to this organization alone, without a person’s API token. It acts for nobody: it changes only the runs and test jobs it carries out, and reaches GitHub only through the GitHub App. It stops working when whoever made it no longer owns the organization.')}
      </p>
      {credentials.error && <ErrorNote message={credentials.error} />}
      {!credentials.data && !credentials.error && <SkeletonRows rows={2} />}
      {credentials.data?.map((credential) => (
        <CredentialCard key={credential.id} credential={credential} owner={user.orgRole === 'owner'} operator={user.role === 'admin'} onChanged={() => void credentials.reload()} />
      ))}
      {credentials.data?.length === 0 && <p className="muted">{t('No runner credentials yet.')}</p>}
      {user.orgRole === 'owner' && <NewCredential operator={user.role === 'admin'} onMade={() => void credentials.reload()} />}
    </section>
  );
}

export function CredentialCard({ credential, owner, operator, onChanged }: { credential: RunnerCredential; owner: boolean; operator: boolean; onChanged: () => void }) {
  const { userById } = useSession();
  const path = `/api/runner-credentials/${credential.id}`;
  const { name } = credential;

  async function letTakeAgentRuns(agentRuns: boolean): Promise<void> {
    await api.patch(path, { agentRuns });
    toast(t('Saved'));
    onChanged();
  }

  return (
    <article className="panel runner-card">
      <header className="runner-head">
        <h3>{name}</h3>
        <Tag tone={credential.agentRuns ? 'blue' : 'neutral'}>{credential.agentRuns ? t('test jobs and agent runs') : t('test jobs only')}</Tag>
        {!credential.works && (
          <Tag tone="amber" title={t('Whoever made it no longer owns the organization, or their account does not work.')}>
            {t('does not work now')}
          </Tag>
        )}
        <code className="runner-id">{credential.hint}</code>
        <span className="filter-spacer" />
        <span className="muted">
          {[
            t('made by {name}, {when}', { name: userById(credential.userId)?.name ?? '—', when: formatDate(credential.createdAt) }),
            credential.lastUsedAt ? t('last used {when}', { when: timeAgo(credential.lastUsedAt) }) : t('never used'),
          ].join(' · ')}
        </span>
      </header>
      {(owner || operator) && (
        <div className="runner-actions">
          {operator && (
            <AskButton
              size="sm"
              question={
                credential.agentRuns
                  ? {
                      title: t('Take agent runs from “{name}”?', { name }),
                      body: t('Its runner gets no more agent runs and cannot finish one it is doing now: that run goes back to the queue after about 10 minutes. Test jobs it still takes.'),
                      confirm: t('Take agent runs away'),
                    }
                  : { title: t('Let “{name}” take agent runs?', { name }), body: keysReachIt(), confirm: t('Allow agent runs') }
              }
              onConfirm={() => letTakeAgentRuns(!credential.agentRuns)}
            >
              {credential.agentRuns ? t('Take agent runs away') : t('Allow agent runs')}
            </AskButton>
          )}
          {owner && (
            <AskButton
              size="sm"
              variant="ghost"
              icon="trash"
              aria-label={t('Revoke “{name}”', { name })}
              question={{
                title: t('Revoke the credential “{name}”?', { name }),
                body: t('Its runner is refused at once: it takes no more work and cannot finish what it is doing now. An agent run it took from the queue goes back there within a minute. What was sent to it by name and any test job it was on fail, since a new credential makes a new runner: they have to be started again on another. This cannot be undone.'),
                confirm: t('Revoke'),
              }}
              onConfirm={async () => {
                await api.del(path);
                toast(t('Credential revoked'));
                onChanged();
              }}
            >
              {t('Revoke')}
            </AskButton>
          )}
        </div>
      )}
    </article>
  );
}

/** Said wherever the administrator decides it. */
const keysReachIt = () => t('An agent run uses the model key of the person who started it, so people’s own keys reach this runner. Allow it only where you trust whoever keeps the machine.');

function NewCredential({ operator, onMade }: { operator: boolean; onMade: () => void }) {
  const [name, setName] = useState('');
  const [agentRuns, setAgentRuns] = useState(false);
  const [fresh, setFresh] = useState<string | null>(null);
  const [busy, run] = useBusy();

  return (
    <>
      <form
        className="panel runner-card"
        onSubmit={(event) => {
          event.preventDefault();
          void run(async () => {
            const created = await api.post<{ token: string }>('/api/runner-credentials', { name, agentRuns });
            setFresh(created.token);
            setName('');
            setAgentRuns(false);
            onMade();
          });
        }}
      >
        <Field label={t('Name of the new credential')} hint={operator ? undefined : t('It takes test jobs only. The administrator of this instance can let it take agent runs too.')}>
          <input className="input" maxLength={80} placeholder={t('Which runner is it for? e.g. “Build server”')} value={name} onChange={(event) => setName(event.target.value)} />
        </Field>
        {operator && (
          <div>
            <label className="check">
              <input type="checkbox" checked={agentRuns} onChange={(event) => setAgentRuns(event.target.checked)} />
              <span>{t('It takes agent runs too')}</span>
            </label>
            <p className="muted runner-keys">{keysReachIt()}</p>
          </div>
        )}
        <div className="runner-actions">
          <Button type="submit" icon="key" disabled={busy || !name.trim()}>
            {t('Create credential')}
          </Button>
        </div>
      </form>
      {fresh && (
        <Dialog
          title={t('The new runner credential')}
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
            <p>
              {t('Give it to the runner as TEAM_HUB_TOKEN. Update a runner that signs in with an API token today before you give it this one, and switch it while it does nothing: it becomes a new runner, so what was sent to the old one by name has to be sent again.')}
            </p>
          </div>
        </Dialog>
      )}
    </>
  );
}
