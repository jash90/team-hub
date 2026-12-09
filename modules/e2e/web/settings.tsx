import { useEffect, useState, type FormEvent } from 'react';

import { api } from '@/api.ts';
import type { E2eAccount } from '@/bindings/E2eAccount.ts';
import type { E2eSettings } from '@/bindings/E2eSettings.ts';
import type { Project } from '@/bindings/Project.ts';
import { RepositoryInput } from '@/components/repository-input.tsx';
import { Button, ErrorNote, Field, SettingsCard, SkeletonForm, Tag, useBusy } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';

import { BranchInput } from './branch-input.tsx';
import { FolderInput } from './folder-input.tsx';
import { VIDEO_MODES, useTestSettings } from './jobs.tsx';
import { BASE } from './shared.tsx';

const TRACE_MODES: [string, string][] = [
  ['on', 'A trace page for every test'],
  ['retain-on-failure', 'A trace page for tests that did not pass'],
  ['off', 'No trace pages'],
];

type Variable = { name: string; value: string };
type Plain = { repo: string; ref: string; directory: string; installCommand: string; runArgs: string; video: string; trace: string; timeoutMinutes: string; appUrl: string };

function plainOf(settings: E2eSettings): Plain {
  return {
    repo: settings.repo ?? '',
    ref: settings.ref,
    directory: settings.directory,
    installCommand: settings.installCommand,
    runArgs: settings.runArgs,
    video: settings.video,
    trace: settings.trace,
    timeoutMinutes: String(settings.timeoutMinutes),
    appUrl: settings.appUrl ?? '',
  };
}

/** Plain variables as rows of name and value. */
function Variables({ rows, disabled, onChange }: { rows: Variable[]; disabled: boolean; onChange: (rows: Variable[]) => void }) {
  const set = (index: number, change: Partial<Variable>) => onChange(rows.map((row, at) => (at === index ? { ...row, ...change } : row)));

  return (
    <div className="e2e-vars">
      {rows.map((row, index) => (
        <div key={index} className="e2e-var">
          <input className="input input-mono" value={row.name} placeholder="APP_URL" aria-label={t('Variable name')} disabled={disabled} onChange={(event) => set(index, { name: event.target.value })} />
          <input className="input input-mono" value={row.value} placeholder="https://staging.example.com" aria-label={t('Variable value')} disabled={disabled} onChange={(event) => set(index, { value: event.target.value })} />
          {!disabled && <Button variant="ghost" icon="trash" aria-label={t('Remove variable')} title={t('Remove variable')} onClick={() => onChange(rows.filter((_, at) => at !== index))} />}
        </div>
      ))}
      {!disabled && (
        <div>
          <Button size="sm" icon="plus" onClick={() => onChange([...rows, { name: '', value: '' }])}>
            {t('Add variable')}
          </Button>
        </div>
      )}
      {disabled && rows.length === 0 && <span className="muted">{t('None.')}</span>}
    </div>
  );
}

/**
 * The names of the secrets the project will have once the form is saved: the stored ones that are
 * not being removed, and the ones being added.
 */
export function secretsAfterSave(stored: string[], changes: Record<string, string | null>): string[] {
  const kept = stored.filter((name) => changes[name] !== null);
  const added = Object.keys(changes).filter((name) => !stored.includes(name) && changes[name] !== null);

  return [...kept, ...added].sort();
}

/** The accounts as they are saved: the rows with a name, each trimmed. */
export function accountsToSave(rows: E2eAccount[]): E2eAccount[] {
  return rows
    .filter((row) => row.name.trim() !== '')
    .map((row) => ({ name: row.name.trim(), usernameSecret: row.usernameSecret.trim(), passwordSecret: row.passwordSecret.trim() }));
}

/**
 * The project's test accounts (TEAM-24): a name, also the session an exploration can start signed
 * in as, and which two of the project's secrets hold its user name and its password. team-hub's own
 * suite signs in with them when the repository has no e2e suite, or the project has no repository.
 */
function Accounts({ rows, secrets, disabled, onChange }: { rows: E2eAccount[]; secrets: string[]; disabled: boolean; onChange: (rows: E2eAccount[]) => void }) {
  const set = (index: number, change: Partial<E2eAccount>) => onChange(rows.map((row, at) => (at === index ? { ...row, ...change } : row)));
  const pick = (index: number, field: 'usernameSecret' | 'passwordSecret', label: string, value: string) => (
    <select className="input input-mono" value={value} aria-label={label} disabled={disabled} onChange={(event) => set(index, { [field]: event.target.value })}>
      <option value="">{t('Pick a secret')}</option>
      {[...new Set([...secrets, ...(value === '' ? [] : [value])])].map((name) => (
        <option key={name} value={name}>
          {name}
        </option>
      ))}
    </select>
  );

  return (
    <div className="e2e-vars">
      {rows.map((row, index) => (
        <div key={index} className="e2e-var">
          <input className="input input-mono" value={row.name} placeholder="admin" aria-label={t('Account name')} disabled={disabled} onChange={(event) => set(index, { name: event.target.value })} />
          {pick(index, 'usernameSecret', t('Secret with the user name of {name}', { name: row.name }), row.usernameSecret)}
          {pick(index, 'passwordSecret', t('Secret with the password of {name}', { name: row.name }), row.passwordSecret)}
          {!disabled && <Button variant="ghost" icon="trash" aria-label={t('Remove account')} title={t('Remove account')} onClick={() => onChange(rows.filter((_, at) => at !== index))} />}
        </div>
      ))}
      {!disabled && (
        <div>
          <Button size="sm" icon="plus" disabled={secrets.length === 0} title={secrets.length === 0 ? t('Add the secrets with the account’s user name and password first.') : undefined} onClick={() => onChange([...rows, { name: '', usernameSecret: '', passwordSecret: '' }])}>
            {t('Add account')}
          </Button>
        </div>
      )}
      {disabled && rows.length === 0 && <span className="muted">{t('None.')}</span>}
    </div>
  );
}

/**
 * Secrets by name. A stored value is never shown: it can be replaced or removed. `changes`
 * holds what the next save does: a new value for a name, or null to remove it.
 */
function Secrets({ stored, changes, disabled, onChange }: { stored: string[]; changes: Record<string, string | null>; disabled: boolean; onChange: (changes: Record<string, string | null>) => void }) {
  const [name, setName] = useState('');
  const [value, setValue] = useState('');
  const [replacing, setReplacing] = useState<string | null>(null);
  const added = Object.keys(changes).filter((key) => !stored.includes(key) && changes[key] !== null);
  const without = (key: string) => Object.fromEntries(Object.entries(changes).filter(([other]) => other !== key));

  function add(): void {
    onChange({ ...changes, [name.trim()]: value });
    setName('');
    setValue('');
  }

  return (
    <div className="e2e-vars">
      {[...stored, ...added].map((key) => {
        const change = changes[key];
        const isStored = stored.includes(key);

        return (
          <div key={key} className="e2e-secret">
            <span className="mono e2e-secret-name">{key}</span>
            {change === null ? <Tag tone="red">{t('will be removed')}</Tag> : change !== undefined ? <Tag tone="amber">{isStored ? t('will be replaced') : t('new, not saved yet')}</Tag> : <Tag tone="green">{t('set')}</Tag>}
            {replacing === key && (
              <input
                className="input input-mono e2e-secret-value"
                type="password"
                autoComplete="new-password"
                autoFocus
                placeholder={t('New value')}
                aria-label={t('New value of {name}', { name: key })}
                value={change ?? ''}
                onChange={(event) => onChange(event.target.value ? { ...changes, [key]: event.target.value } : without(key))}
              />
            )}
            <span className="filter-spacer" />
            {!disabled && change === undefined && replacing !== key && (
              <>
                <Button size="sm" onClick={() => setReplacing(key)}>
                  {t('Replace')}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => onChange({ ...changes, [key]: null })}>
                  {t('Remove')}
                </Button>
              </>
            )}
            {!disabled && (change !== undefined || replacing === key) && (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  setReplacing(null);
                  onChange(without(key));
                }}
              >
                {t('Undo')}
              </Button>
            )}
          </div>
        );
      })}
      {stored.length + added.length === 0 && disabled && <span className="muted">{t('None.')}</span>}
      {!disabled && (
        <div className="e2e-var">
          <input className="input input-mono" value={name} placeholder="PAYMENT_API_KEY" aria-label={t('Secret name')} onChange={(event) => setName(event.target.value)} />
          <input className="input input-mono" type="password" autoComplete="new-password" value={value} placeholder={t('Value')} aria-label={t('Secret value')} onChange={(event) => setValue(event.target.value)} />
          <Button icon="plus" disabled={!name.trim() || !value} onClick={add}>
            {t('Add secret')}
          </Button>
        </div>
      )}
    </div>
  );
}

/** How a runner runs the project's suite: for project administrators; others read it. */
export function TestSettings({ project }: { project: Project }) {
  const settings = useTestSettings(project);
  const admin = project.role === 'admin';
  const [plain, setPlain] = useState<Plain | null>(null);
  const [env, setEnv] = useState<Variable[]>([]);
  const [secrets, setSecrets] = useState<Record<string, string | null>>({});
  const [accounts, setAccounts] = useState<E2eAccount[]>([]);
  const [busy, run] = useBusy();
  const loaded = settings.data;

  // What the server holds fills the form: at first, and again after each save.
  useEffect(() => {
    if (loaded) {
      setPlain(plainOf(loaded));
      setEnv(Object.entries(loaded.env).map(([name, value]) => ({ name, value })));
      setSecrets({});
      setAccounts(loaded.accounts);
    }
  }, [loaded]);

  if (!loaded || !plain) {
    return settings.error ? <ErrorNote message={settings.error} /> : <SkeletonForm fields={4} />;
  }

  const set = (change: Partial<Plain>) => setPlain({ ...plain, ...change });

  function save(event: FormEvent): void {
    event.preventDefault();

    if (!plain) {
      return;
    }

    void run(async () => {
      const saved = await api.put<E2eSettings>(`${BASE}/projects/${project.key}/settings`, {
        ...plain,
        repo: plain.repo.trim() || null,
        appUrl: plain.appUrl.trim() || null,
        timeoutMinutes: Number(plain.timeoutMinutes) || 0,
        env: Object.fromEntries(env.filter((row) => row.name.trim()).map((row) => [row.name.trim(), row.value])),
        secrets,
        accounts: accountsToSave(accounts),
      });
      settings.set(saved);
    }, t('Test settings saved'));
  }

  return (
    <SettingsCard
      title={t('Running the tests')}
      lead={t('A runner checks the repository out, installs the suite and runs it with recording on. Set the repository to let members start test jobs from the Tests page. An app to explore needs no repository and no suite: team-hub’s own suite explores it.')}
    >
      <form className="form e2e-settings" onSubmit={save}>
        <div className="form-row e2e-settings-row">
          <Field
            label={t('Repository')}
            hint={
              loaded.projectRepo
                ? t('owner/name on GitHub. Empty: {repo}, the repository connected in the project’s GitHub settings, and it follows them.', { repo: loaded.projectRepo })
                : t('owner/name on GitHub. Empty: the repository connected in the project’s GitHub settings; with none, no test jobs.')
            }
          >
            <RepositoryInput projectKey={project.key} value={plain.repo} placeholder={loaded.projectRepo ?? 'acme/shop'} disabled={!admin} onChange={(repo) => set({ repo })} />
          </Field>
          <Field label={t('Branch, tag or commit')} hint={t('What a job runs unless it names another. Empty: the repository’s default branch.')}>
            <BranchInput projectKey={project.key} savedRepo={loaded.repo ?? loaded.projectRepo} value={plain.ref} disabled={!admin} onChange={(ref) => set({ ref })} />
          </Field>
        </div>
        <div className="form-row e2e-settings-row">
          <Field
            label={t('Directory of the suite')}
            hint={t('Optional. Runners find the suites on each branch themselves (a folder whose e2e.config.ts imports e2e); a folder here narrows the search to it where a branch has it. Pick one of the folders they found, or type another. Empty: the whole repository.')}
          >
            <FolderInput projectKey={project.key} value={plain.directory} disabled={!admin} onChange={(directory) => set({ directory })} />
          </Field>
          <Field
            label={t('Install command')}
            hint={t('Empty: picked from the lockfile where the dependencies go: npm ci, pnpm install --frozen-lockfile, yarn install, bun install --frozen-lockfile; npm install without one.')}
          >
            <input className="input input-mono" value={plain.installCommand} placeholder={t('from the lockfile')} disabled={!admin} onChange={(event) => set({ installCommand: event.target.value })} />
          </Field>
        </div>
        <div className="form-row e2e-settings-row">
          <Field label={t('Extra arguments for e2e run')}>
            <input className="input input-mono" value={plain.runArgs} placeholder="--workers 2" disabled={!admin} onChange={(event) => set({ runArgs: event.target.value })} />
          </Field>
          <Field label={t('Stop a job after (minutes)')} hint={t('At most 240.')}>
            <input className="input input-number" type="number" min={1} max={240} value={plain.timeoutMinutes} disabled={!admin} onChange={(event) => set({ timeoutMinutes: event.target.value })} />
          </Field>
        </div>
        <div className="form-row e2e-settings-row">
          <Field label={t('Video')} hint={t('A recording lets people watch the test afterwards, step by step.')}>
            <select className="input" value={plain.video} disabled={!admin} onChange={(event) => set({ video: event.target.value })}>
              {VIDEO_MODES.map(([mode, label]) => (
                <option key={mode} value={mode}>
                  {t(label)}
                </option>
              ))}
            </select>
          </Field>
          <Field label={t('Trace pages')}>
            <select className="input" value={plain.trace} disabled={!admin} onChange={(event) => set({ trace: event.target.value })}>
              {TRACE_MODES.map(([mode, label]) => (
                <option key={mode} value={mode}>
                  {t(label)}
                </option>
              ))}
            </select>
          </Field>
        </div>
        <div className="form-row e2e-settings-row">
          <Field
            label={t('App to explore')}
            hint={t('The address an exploration opens (Tests → Explore the app): the suite’s config is pointed at it, or team-hub’s own suite when the repository has none or there is no repository. The agent clicks freely and can change data, so give a test or staging copy, not production. Empty: no explorations.')}
          >
            <input className="input input-mono" type="url" value={plain.appUrl} placeholder="https://staging.example.com" disabled={!admin} onChange={(event) => set({ appUrl: event.target.value })} />
          </Field>
        </div>
        <div className="e2e-settings-group">
          <span className="field-label">{t('Variables')}</span>
          <span className="field-hint">{t('Plain values the suite reads from its environment, such as the address of the app under test.')}</span>
          <Variables rows={env} disabled={!admin} onChange={setEnv} />
        </div>
        <div className="e2e-settings-group">
          <span className="field-label">{t('Secrets')}</span>
          <span className="field-hint">{t('Stored encrypted and never shown again. A runner receives them only when it takes a job of this project.')}</span>
          <Secrets stored={loaded.secretNames} changes={secrets} disabled={!admin} onChange={setSecrets} />
        </div>
        <div className="e2e-settings-group">
          <span className="field-label">{t('Test accounts')}</span>
          <span className="field-hint">
            {t('What team-hub’s own suite signs in with where the repository has no e2e suite, or there is none: each names the secrets that hold its user name and password. An exploration can start signed in as one; a setup test signs in first. Only the password stays hidden: the user name shows in reports and traces, and the model reads it.')}
          </span>
          <Accounts rows={accounts} secrets={secretsAfterSave(loaded.secretNames, secrets)} disabled={!admin} onChange={setAccounts} />
        </div>
        {admin ? (
          <div>
            <Button variant="primary" type="submit" disabled={busy}>
              {t('Save test settings')}
            </Button>
          </div>
        ) : (
          <p className="muted">{t('Only a project administrator changes these settings.')}</p>
        )}
      </form>
    </SettingsCard>
  );
}
