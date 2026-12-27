import { useEffect, useState } from 'react';

import { Button, ConfirmDialog, ErrorNote, Field, SkeletonForm, Tag, useBusy } from '@web/components/ui.tsx';
import { currentLanguage, formatDateTime, setLanguage, t, timeAgo } from '@web/i18n/index.ts';
import { core } from '../api.ts';
import { openExternal, web } from '../bridge.ts';
import type { ClaudeLoginView } from '../bindings/ClaudeLoginView.ts';
import type { CodexSignInView } from '../bindings/CodexSignInView.ts';
import type { ConnectionStatus } from '../bindings/ConnectionStatus.ts';
import type { Settings } from '../bindings/Settings.ts';
import { useRemote } from '../live.ts';
import { useSession } from '../session.tsx';
import { RecordingsCard } from './recordings.tsx';
import { RepositoriesFolderSetting } from './repositories-folder.tsx';
import { UpdatesCard } from './updates.tsx';

/** The language and the theme are chosen here, once; the tracker in the window follows. */
function Appearance() {
  const [theme, setTheme] = useState(() => document.documentElement.dataset.theme ?? (window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'));

  function choose(next: 'light' | 'dark'): void {
    document.documentElement.dataset.theme = next;
    setTheme(next);
    void web.set('theme', next).catch(() => undefined);

    try {
      window.localStorage.setItem('team-hub:theme', next);
    } catch {
      // The theme still applies to this window.
    }
  }

  function speak(next: 'en' | 'pl'): void {
    if (next !== currentLanguage()) {
      // The tracker follows; told first, because the app's own interface reloads next.
      void web
        .set('language', next)
        .catch(() => undefined)
        .then(() => setLanguage(next));
    }
  }

  return (
    <section className="panel settings-card">
      <header className="panel-head">
        <h2>{t('Appearance')}</h2>
      </header>
      <div className="list-row">
        <span className="desk-setting-name">{t('Language')}</span>
        <Button size="sm" variant={currentLanguage() === 'pl' ? 'primary' : 'default'} onClick={() => speak('pl')}>
          Polski
        </Button>
        <Button size="sm" variant={currentLanguage() === 'en' ? 'primary' : 'default'} onClick={() => speak('en')}>
          English
        </Button>
      </div>
      <div className="list-row">
        <span className="desk-setting-name">{t('Theme')}</span>
        <Button size="sm" variant={theme === 'light' ? 'primary' : 'default'} icon="sun" onClick={() => choose('light')}>
          {t('Light')}
        </Button>
        <Button size="sm" variant={theme === 'dark' ? 'primary' : 'default'} icon="moon" onClick={() => choose('dark')}>
          {t('Dark')}
        </Button>
      </div>
    </section>
  );
}

/** Why Codex (ChatGPT) cannot run on this computer, in the person's words (TEAM-117). */
function codexUnavailable(view: CodexSignInView): string {
  const version = view.codexVersion;

  switch (view.unavailable) {
    case 'runtime_pending':
      return t('Codex (ChatGPT) becomes available when the agent runtime is ready: TeamHub is downloading it now.');
    case 'no_helper':
      return t('Codex (ChatGPT) cannot run on this computer yet: its helper comes with the agent runtime, which is not ready. Download the agent runtime from the tray menu.');
    case 'no_helper_beside_script':
      return t('Codex (ChatGPT) cannot run on this computer: its helper (codex-main.ts) is not beside the script of the agent’s helper.');
    case 'no_sandbox':
      return t('Codex (ChatGPT) cannot run on this computer: there is no working shell sandbox here, and Codex reads and writes only through one.');
    case 'no_cli':
      return t('Codex (ChatGPT) cannot run on this computer: the Codex CLI is not installed. Install version {version} with npm install --global @openai/codex@{version}, then restart TeamHub.', { version });
    case 'other_version':
      // No detail: the CLI answered with no version number in its answer.
      if (view.detail == null) {
        return t('Codex (ChatGPT) cannot run on this computer: the Codex CLI at {cli} gave no version number, and TeamHub needs {version}. Install it with npm install --global @openai/codex@{version}, then restart TeamHub.', {
          cli: view.cli ?? 'codex',
          version,
        });
      }

      return t('Codex (ChatGPT) cannot run on this computer: the Codex CLI at {cli} is version {found}, and TeamHub needs {version}. Install it with npm install --global @openai/codex@{version}, then restart TeamHub.', {
        cli: view.cli ?? 'codex',
        found: view.detail,
        version,
      });
    case 'no_version':
      return t('Codex (ChatGPT) cannot run on this computer: the Codex CLI at {cli} did not tell its version ({detail}).', { cli: view.cli ?? 'codex', detail: view.detail ?? '' });
    default:
      return t('Codex (ChatGPT) cannot run on this computer: it needs the Codex CLI {version} and a shell sandbox.', { version });
  }
}

/**
 * Codex on the person's own Codex (ChatGPT) sign-in (TEAM-100): signed in here once, in a Codex
 * folder of the app's own, and each thread gets a copy of the sign-in for its turn alone.
 */
function CodexSignIn() {
  // Read again when the core looked for Codex again: once the agent runtime is placed, Codex can
  // run without a restart (TEAM-117).
  const loaded = useRemote(
    () => core.codexSignIn(),
    [],
    (event) => event.type === 'data_changed' && event.scope === 'codex',
  );
  const [view, setView] = useState<CodexSignInView | undefined>();
  const [leaving, setLeaving] = useState(false);
  const [busy, run] = useBusy();

  useEffect(() => setView(loaded.data), [loaded.data]);

  // Codex opens the browser by itself; until the person is back, the card waits for the sign-in,
  // also one started before the card was opened again.
  const signingIn = view?.signingIn === true;

  useEffect(() => {
    if (!signingIn) {
      return;
    }

    let current = true;

    void core
      .codexSignInWait()
      .then((done) => current && setView(done))
      .catch(() => undefined);

    return () => {
      current = false;
    };
  }, [signingIn]);

  if (!view) {
    return null;
  }

  async function signIn(): Promise<void> {
    const started = await run(() => core.codexSignInStart());

    if (started) {
      // Under way: the effect above waits for it. Already over: what it ended with is read now.
      setView(started.signingIn ? started : await core.codexSignInWait().catch(() => started));
    }
  }

  async function cancel(): Promise<void> {
    setView(await core.codexSignInCancel());
  }

  async function resume(): Promise<void> {
    const resumed = await run(() => core.codexSignInResume());

    if (resumed) {
      setView(resumed);
    }
  }

  return (
    <section className="panel settings-card">
      <header className="panel-head">
        <h2>Codex</h2>
        <Tag tone={view.signedIn ? 'green' : 'amber'}>{view.signedIn ? t('signed in') : t('not signed in')}</Tag>
      </header>
      <p className="muted">
        {t('Sign in to Codex with your ChatGPT account to run Codex (ChatGPT) on this computer. The sign-in is kept in the app’s own folder, not in your ~/.codex; each thread gets a copy for its turn alone, deleted when the turn ends.')}
      </p>
      {!view.available && <p className="muted">{codexUnavailable(view)}</p>}
      {view.signingIn ? (
        <div className="list-row" role="status">
          <span className="pulse-dot" aria-hidden="true" />
          <span>{t('Finish signing in in your browser.')}</span>
          {view.url && (
            <Button size="sm" onClick={() => void openExternal(view.url as string)}>
              {t('Open the sign-in page')}
            </Button>
          )}
          <Button size="sm" onClick={cancel}>
            {t('Cancel')}
          </Button>
        </div>
      ) : (
        <div className="list-row">
          {view.available && (
            <Button variant={view.signedIn ? 'default' : 'primary'} disabled={busy} onClick={signIn}>
              {view.signedIn ? t('Sign in to Codex again') : t('Sign in to Codex')}
            </Button>
          )}
          {view.signedIn && (
            <Button variant="danger" disabled={busy} onClick={() => setLeaving(true)}>
              {t('Sign out of Codex')}
            </Button>
          )}
        </div>
      )}
      {view.signedIn && view.limitedUntil && (
        // At its ChatGPT usage limit (TEAM-156): nothing is offered on the sign-in until it resets.
        <div className="list-row" role="status">
          <span>
            {t('Usage limit reached: explorations and Codex threads resume at {time}.', { time: formatDateTime(view.limitedUntil) })}
          </span>
          <Button size="sm" disabled={busy} onClick={resume}>
            {t('Resume now')}
          </Button>
        </div>
      )}
      {view.error && <ErrorNote message={view.error} />}
      {leaving && (
        <ConfirmDialog
          title={t('Sign out of Codex?')}
          body={t('The app’s copy of your Codex sign-in is deleted, and this computer stops offering Codex (ChatGPT) to runs. Threads working now finish their turn.')}
          confirm={t('Sign out of Codex')}
          danger
          onConfirm={async () => setView(await core.codexSignOut())}
          onClose={() => setLeaving(false)}
        />
      )}
    </section>
  );
}

/**
 * The person's Claude subscription for explorations (TEAM-157): one line saying whether the Claude Code
 * login of this computer is a subscription explorations can run on, checked at the start and every 30
 * minutes, or until when it is at its usage limit.
 */
function ClaudeSubscription() {
  const loaded = useRemote(
    () => core.claudeLogin(),
    [],
    (event) => event.type === 'data_changed' && event.scope === 'claude-login',
  );
  const [view, setView] = useState<ClaudeLoginView | undefined>();
  const [busy, run] = useBusy();

  useEffect(() => setView(loaded.data), [loaded.data]);

  if (!view) {
    return null;
  }

  async function resume(): Promise<void> {
    const resumed = await run(() => core.claudeLoginResume());

    if (resumed) {
      setView(resumed);
    }
  }

  const state = !view.checked
    ? t('checking…')
    : view.subscription && view.limitedUntil
      ? t('limited until {time}', { time: formatDateTime(view.limitedUntil) })
      : view.subscription
        ? t('available ({plan})', { plan: view.subscription })
        : t('not signed in');

  return (
    <section className="panel settings-card">
      <div className="list-row" role="status">
        <span>{t('Claude subscription for explorations: {state}', { state })}</span>
        {view.subscription && view.limitedUntil && (
          <Button size="sm" disabled={busy} onClick={resume}>
            {t('Resume now')}
          </Button>
        )}
      </div>
      {view.checked && !view.subscription && view.why && <p className="muted">{view.why}</p>}
    </section>
  );
}

export function SettingsView({ onStatus }: { onStatus: (status: ConnectionStatus) => void }) {
  const { status } = useSession();
  const loaded = useRemote(() => core.settings(), []);
  const models = useRemote(() => core.models(), []);
  const [draft, setDraft] = useState<Settings | undefined>();
  const [leaving, setLeaving] = useState(false);
  const [busy, run] = useBusy();

  useEffect(() => setDraft(loaded.data), [loaded.data]);

  if (!draft) {
    return loaded.error ? <ErrorNote message={loaded.error} /> : <SkeletonForm fields={4} />;
  }

  const change = <K extends keyof Settings>(name: K, value: Settings[K]) => setDraft({ ...draft, [name]: value });
  const dirty = JSON.stringify(draft) !== JSON.stringify(loaded.data);

  async function save(): Promise<void> {
    const saved = await run(() => core.saveSettings(draft as Settings), t('Saved'));

    if (saved) {
      loaded.set(saved);
      onStatus(await core.status());
    }
  }

  return (
    <div className="desk-view">
      <h1>{t('Settings')}</h1>
      <Appearance />
      <section className="panel settings-card">
        <header className="panel-head">
          <h2>{t('Connection')}</h2>
          <Tag tone={status.online ? 'green' : 'amber'}>{status.online ? t('online') : t('offline')}</Tag>
        </header>
        <p>
          <code>{status.serverUrl}</code> {status.user && <span className="muted">· {status.user.name}</span>} {status.serverVersion && <span className="muted">· TeamHub {status.serverVersion}</span>}
        </p>
        <p className="muted">
          {status.cache === 'encrypted'
            ? t('The copy of the server’s data on this computer is encrypted; its key and the API token are in the system keychain.')
            : t('This computer has no keychain the app can use, so the copy of the server’s data is not kept between runs.')}
        </p>
        {status.error && <ErrorNote message={status.error} />}
        <div>
          <Button variant="danger" onClick={() => setLeaving(true)}>
            {t('Disconnect')}
          </Button>
        </div>
      </section>
      <section className="panel settings-card">
        <header className="panel-head">
          <h2>{t('Runner')}</h2>
          {status.runner.runsApi === false && <Tag tone="amber">{t('this server has no agent runs')}</Tag>}
          {status.runner.lastHeartbeat && <span className="muted">{t('last seen by the server {when}', { when: timeAgo(status.runner.lastHeartbeat) })}</span>}
        </header>
        <p className="muted">{t('As a runner this computer takes the work delegated to an AI agent on the web, for projects that have a repository mapped here, while the app is open.')}</p>
        <label className="check">
          <input type="checkbox" checked={draft.runnerEnabled} onChange={(event) => change('runnerEnabled', event.target.checked)} />
          <span>{t('Take runs delegated on the web')}</span>
        </label>
        <div className="form-row">
          <Field label={t('Name shown on the web')}>
            <input className="input" value={draft.runnerName} onChange={(event) => change('runnerName', event.target.value)} />
          </Field>
          <Field label={t('Threads working at once')} hint={t('The rest wait their turn.')}>
            <input className="input input-number" type="number" min={1} max={16} value={draft.maxRunning} onChange={(event) => change('maxRunning', Number(event.target.value))} />
          </Field>
        </div>
        {status.runner.error && <ErrorNote message={status.runner.error} />}
      </section>
      <section className="panel settings-card">
        <header className="panel-head">
          <h2>{t('Agent')}</h2>
          <Tag tone={status.claudeCodeSandbox === 'available' ? 'green' : 'amber'}>{status.claudeCodeSandbox === 'available' ? t('shell sandbox available') : t('no shell sandbox here')}</Tag>
        </header>
        <div className="form-row">
          <Field label={t('Default model')}>
            <input className="input" list="desk-models" value={draft.defaultModel} onChange={(event) => change('defaultModel', event.target.value)} />
          </Field>
          <Field label={t('Turns per run')}>
            <input className="input input-number" type="number" min={1} max={500} value={draft.maxTurns} onChange={(event) => change('maxTurns', Number(event.target.value))} />
          </Field>
          <Field label={t('Node command')} hint={t('Runs the helper that talks to the Claude Agent SDK. Takes effect after a restart.')}>
            <input className="input input-mono" value={draft.nodeCommand} onChange={(event) => change('nodeCommand', event.target.value)} />
          </Field>
        </div>
        <datalist id="desk-models">
          {(models.data ?? []).map((name) => (
            <option key={name} value={name} />
          ))}
        </datalist>
        <label className="check">
          <input type="checkbox" checked={draft.testJobs} onChange={(event) => change('testJobs', event.target.checked)} />
          <span>{t('Run test suites on this computer')}</span>
        </label>
        <label className="check">
          <input type="checkbox" checked={draft.testJobsFromQueue} disabled={!draft.testJobs} onChange={(event) => change('testJobsFromQueue', event.target.checked)} />
          <span>{t('Also take the team’s queued test jobs')}</span>
        </label>
        <label className="check">
          <input type="checkbox" checked={draft.sendRecordings} disabled={!draft.testJobs} onChange={(event) => change('sendRecordings', event.target.checked)} />
          <span>{t('Also send recordings to the server')}</span>
        </label>
        <p className="muted">
          {t('Running a suite is running a repository’s code on this computer, so by default it happens only for the jobs you send here by name. A job gets a folder of its own and only the variables its project’s test settings list; where the system has a sandbox it can write nowhere else and cannot read your keys.')}
        </p>
        <label className="check">
          <input type="checkbox" checked={draft.allowUnsandboxedShell} onChange={(event) => change('allowUnsandboxedShell', event.target.checked)} />
          <span>{t('Give threads a shell even where the system cannot confine it')}</span>
        </label>
        <p className="muted">
          {t('Where the operating system has a sandbox, a thread’s shell has no network and can write only inside its working tree. Where it has none, threads work without a shell unless you allow it here; then only the deny list stands between the agent and this computer. Takes effect after a restart.')}
        </p>
      </section>
      <RecordingsCard />
      <RepositoriesFolderSetting folder={draft.repositoriesFolder} onChange={(folder) => change('repositoriesFolder', folder)} />
      <CodexSignIn />
      <ClaudeSubscription />
      <UpdatesCard fallback={status.appVersion} />
      <div className="row-end">
        <span className="muted">TeamHub desktop {status.appVersion}</span>
        <Button variant="primary" disabled={!dirty || busy} onClick={save}>
          {t('Save')}
        </Button>
      </div>
      {leaving && (
        <ConfirmDialog
          title={t('Disconnect from the server?')}
          body={t('The token is removed from the keychain, and on the server too when the app got it by signing in here. The stored copy of the server’s data is deleted. Threads, working trees and repositories stay.')}
          confirm={t('Disconnect')}
          danger
          onConfirm={async () => {
            const status = await core.disconnect();

            // The tracker's sign-in on this computer goes with the connection.
            await web.forget().catch(() => undefined);
            onStatus(status);
          }}
          onClose={() => setLeaving(false)}
        />
      )}
    </div>
  );
}
