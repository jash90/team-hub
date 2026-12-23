import { useEffect, useRef, useState, type FormEvent } from 'react';

import { ApiError, api } from '@/api.ts';
import type { E2eAccount } from '@/bindings/E2eAccount.ts';
import type { E2eAccountInput } from '@/bindings/E2eAccountInput.ts';
import type { E2eSettings } from '@/bindings/E2eSettings.ts';
import type { Project } from '@/bindings/Project.ts';
import { RepositoryInput } from '@/components/repository-input.tsx';
import { Button, ErrorNote, Field, SettingsCard, SkeletonForm, StandingToast, Tag, toast, useBusy } from '@/components/ui.tsx';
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
type Plain = { repo: string; ref: string; directory: string; installCommand: string; runArgs: string; video: string; trace: string; timeoutMinutes: string; scenarioBatchSize: string; appUrl: string };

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
    scenarioBatchSize: String(settings.scenarioBatchSize),
    appUrl: settings.appUrl ?? '',
  };
}

/** The code of the server's refusal of a repository no GitHub App installation reaches (TEAM-96, `settings::UNREACHABLE_REPO`). */
export const UNREACHABLE_REPO = 'repo_unreachable';

/** The server's message when a save was refused for a repository no GitHub App installation of the organization reaches; null for any other failure. */
export function repoRefusal(error: unknown): string | null {
  return error instanceof ApiError && error.code === UNREACHABLE_REPO ? error.message : null;
}

/**
 * A failed save of the settings: the refusal of an unreachable repository goes to `show`, for the
 * field, where the way to keep it anyway is. The failure is thrown in every case, so `useBusy`
 * toasts it too: the Save button is far below the field, which may be out of sight.
 */
export function failedSave(error: unknown, show: (refusal: string) => void): never {
  const refusal = repoRefusal(error);

  if (refusal !== null) {
    show(refusal);
  }

  throw error;
}

/**
 * The refusal of a repository no installation reaches, with the server's message, which names the
 * fix, and the way to keep it anyway: for people's own runners and the desktop app, which clone
 * it as a person, it is a working setup.
 */
export function RepoRefusal({ message, disabled, onKeep }: { message: string; disabled?: boolean; onKeep: () => void }) {
  return (
    <div className="e2e-repo-refusal">
      <ErrorNote message={message} />
      <div className="e2e-repo-refusal-keep">
        <span className="muted">{t('People’s own runners and the desktop app clone it as the person who runs them, so they can still test it.')}</span>
        <Button size="sm" disabled={disabled} onClick={onKeep}>
          {t('Save anyway, for our own runners')}
        </Button>
      </div>
    </div>
  );
}

/**
 * The repository the page warns about (`RepoUnreachableNote`): the one tested, which no installation
 * reaches. With an empty field that is the project's own repository, whose jobs a shared runner
 * cannot clone either. Null while it is reached, or with nothing to test.
 */
export function unreachableRepo(settings: Pick<E2eSettings, 'repo' | 'projectRepo' | 'repoUnreachable'>): string | null {
  return settings.repoUnreachable ? (settings.repo ?? settings.projectRepo) : null;
}

/** A repository saved before, kept anyway, or tested by an empty field, that no installation reaches: what that means for the runners. */
export function RepoUnreachableNote({ repo }: { repo: string }) {
  return (
    <div className="note" role="status">
      {t('No GitHub App installation of the organization reaches {repo}: a shared runner cannot clone it, only people’s own runners and the desktop app can. For a shared runner to clone it, the organization’s GitHub App has to be installed on it and not suspended, and the repository connected in the project’s GitHub settings.', { repo })}
    </div>
  );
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

/** A test account as the form holds it: what is typed, whether a password is stored, and the name it was saved under (null for a new one). */
export type AccountRow = { name: string; login: string; password: string; hasPassword: boolean; savedAs: string | null };

/** The rows of the accounts as the server holds them: no password typed yet. */
export function accountRows(accounts: E2eAccount[]): AccountRow[] {
  return accounts.map((account) => ({ name: account.name, login: account.login, password: '', hasPassword: account.hasPassword, savedAs: account.name }));
}

/**
 * The accounts as they are saved: the rows with a name, name and login trimmed, a password only
 * when one was typed (none keeps the stored one), and the name each was saved under, so that its
 * stored password goes with it when it is renamed. A new row has none: it takes nothing stored
 * before, even under the name of an account removed in the same save.
 */
export function accountsToSave(rows: AccountRow[]): E2eAccountInput[] {
  return rows
    .filter((row) => row.name.trim() !== '')
    .map((row) => {
      const name = row.name.trim();

      return { name, login: row.login.trim(), password: row.password === '' ? null : row.password, previousName: row.savedAs };
    });
}

/**
 * The project's test accounts (TEAM-24, TEAM-89): a name, also the session an exploration can start
 * signed in as, a login, and a password that is stored for the account alone and never shown back.
 * team-hub's own suite signs in with them when the repository has no e2e suite, or the project has
 * no repository.
 */
function Accounts({ rows, disabled, onChange }: { rows: AccountRow[]; disabled: boolean; onChange: (rows: AccountRow[]) => void }) {
  const set = (index: number, change: Partial<AccountRow>) => onChange(rows.map((row, at) => (at === index ? { ...row, ...change } : row)));

  return (
    <div className="e2e-vars">
      {rows.map((row, index) => (
        <div key={index} className="e2e-var">
          <input className="input input-mono" value={row.name} placeholder="admin" aria-label={t('Account name')} disabled={disabled} onChange={(event) => set(index, { name: event.target.value })} />
          <input
            className="input"
            value={row.login}
            placeholder="qa@example.com"
            autoComplete="off"
            aria-label={t('Login of {name}', { name: row.name })}
            disabled={disabled}
            onChange={(event) => set(index, { login: event.target.value })}
          />
          <input
            className="input"
            type="password"
            autoComplete="new-password"
            value={row.password}
            placeholder={row.hasPassword ? t('password set') : t('Password')}
            title={row.hasPassword ? t('Empty keeps the stored password.') : undefined}
            aria-label={t('Password of {name}', { name: row.name })}
            disabled={disabled}
            onChange={(event) => set(index, { password: event.target.value })}
          />
          {!disabled && <Button variant="ghost" icon="trash" aria-label={t('Remove account')} title={t('Remove account')} onClick={() => onChange(rows.filter((_, at) => at !== index))} />}
        </div>
      ))}
      {!disabled && (
        <div>
          <Button size="sm" icon="plus" onClick={() => onChange([...rows, { name: '', login: '', password: '', hasPassword: false, savedAs: null }])}>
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
 * holds what the next save does: a new value for a name, or null to remove it. `former` are the
 * secrets that held a test account's user name or password before accounts had their own (TEAM-89):
 * no account uses them now, and a person removes them once nothing else reads them.
 */
export function Secrets({
  stored,
  former,
  changes,
  disabled,
  onChange,
}: {
  stored: string[];
  former: string[];
  changes: Record<string, string | null>;
  disabled: boolean;
  onChange: (changes: Record<string, string | null>) => void;
}) {
  const [name, setName] = useState('');
  const [value, setValue] = useState('');
  const [replacing, setReplacing] = useState<string | null>(null);
  const added = Object.keys(changes).filter((key) => !stored.includes(key) && changes[key] !== null);
  // A name such as `constructor` is a property every object has: only a change of its own counts.
  const changeOf = (key: string) => (Object.hasOwn(changes, key) ? changes[key] : undefined);
  const without = (key: string) => Object.fromEntries(Object.entries(changes).filter(([other]) => other !== key));

  function add(): void {
    onChange({ ...changes, [name.trim()]: value });
    setName('');
    setValue('');
  }

  return (
    <div className="e2e-vars">
      {[...stored, ...added].map((key) => {
        const change = changeOf(key);
        const isStored = stored.includes(key);

        return (
          <div key={key} className="e2e-secret">
            <span className="mono e2e-secret-name">{key}</span>
            {change === null ? <Tag tone="red">{t('will be removed')}</Tag> : change !== undefined ? <Tag tone="amber">{isStored ? t('will be replaced') : t('new, not saved yet')}</Tag> : <Tag tone="green">{t('set')}</Tag>}
            {isStored && change !== null && former.includes(key) && (
              <Tag title={t('It held a test account’s user name or password before accounts had their own. A run signs in with the account’s own login and password, whatever this secret holds; a suite in the repository may still read it to declare the account. Remove it once nothing does.')}>{t('no longer used by accounts')}</Tag>
            )}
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

/** The form as `settings` fill it. */
function formOf(settings: E2eSettings) {
  return { plain: plainOf(settings), env: Object.entries(settings.env).map(([name, value]) => ({ name, value })), secrets: {}, accounts: accountRows(settings.accounts) };
}

/** How a runner runs the project's suite: for project administrators; others read it. */
export function TestSettings({ project }: { project: Project }) {
  const settings = useTestSettings(project);
  const admin = project.role === 'admin';
  const [plain, setPlain] = useState<Plain | null>(null);
  const [env, setEnv] = useState<Variable[]>([]);
  const [secrets, setSecrets] = useState<Record<string, string | null>>({});
  const [accounts, setAccounts] = useState<AccountRow[]>([]);
  // The server's refusal of the repository typed (TEAM-96), until it is changed or kept anyway.
  const [refused, setRefused] = useState<string | null>(null);
  const [busy, run] = useBusy();
  const loaded = settings.data;
  // The form as the server last filled it: one that still says this has nothing typed in it.
  const filled = useRef<string | null>(null);
  // Saved elsewhere while somebody fills it in here: saving this form would undo that (TEAM-195).
  const [newer, setNewer] = useState(false);

  function fill(from: E2eSettings): void {
    const form = formOf(from);

    filled.current = JSON.stringify(form);
    setPlain(form.plain);
    setEnv(form.env);
    setSecrets(form.secrets);
    setAccounts(form.accounts);
    setNewer(false);
  }

  // What the server holds fills the form: at first, again after each save, and whenever it is loaded
  // again while nobody has typed anything (TEAM-195).
  useEffect(() => {
    if (!loaded) {
      return;
    }

    if (filled.current === null || filled.current === JSON.stringify({ plain, env, secrets, accounts })) {
      fill(loaded);
    } else if (!busy && filled.current !== JSON.stringify(formOf(loaded))) {
      setNewer(true);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loaded]);

  if (!loaded || !plain) {
    return settings.error ? <ErrorNote message={settings.error} /> : <SkeletonForm fields={4} />;
  }

  const unreachable = unreachableRepo(loaded);
  // What the server answers fills the form, so nothing is typed into it meanwhile.
  const locked = !admin || busy;

  const set = (change: Partial<Plain>) => {
    setPlain({ ...plain, ...change });

    if (change.repo !== undefined) {
      setRefused(null);
    }
  };

  function save(ownRunnersOnly: boolean): void {
    if (!plain) {
      return;
    }

    void run(async () => {
      let saved: E2eSettings;

      try {
        saved = await api.put<E2eSettings>(`${BASE}/projects/${project.key}/settings`, {
          ...plain,
          repo: plain.repo.trim() || null,
          appUrl: plain.appUrl.trim() || null,
          timeoutMinutes: Number(plain.timeoutMinutes) || 0,
          scenarioBatchSize: Number(plain.scenarioBatchSize) || 0,
          env: Object.fromEntries(env.filter((row) => row.name.trim()).map((row) => [row.name.trim(), row.value])),
          secrets,
          accounts: accountsToSave(accounts),
          ownRunnersOnly,
        });
      } catch (error) {
        failedSave(error, setRefused);
      }

      setRefused(null);
      fill(saved);
      settings.set(saved);
      toast(t('Test settings saved'));
    });
  }

  function submit(event: FormEvent): void {
    event.preventDefault();
    save(false);
  }

  return (
    <SettingsCard
      title={t('Running the tests')}
      lead={t('A runner checks the repository out, installs the suite and runs it with recording on. Set the repository to let members start test jobs from the Tests page. An app to explore needs no repository and no suite: team-hub’s own suite explores it.')}
    >
      {newer && (
        <StandingToast
          text={t('The test settings were saved elsewhere while you are editing them. Saving yours replaces those.')}
          action={{ label: t('Discard mine, show it'), run: () => fill(loaded) }}
          onClose={() => setNewer(false)}
        />
      )}
      <form className="form e2e-settings" onSubmit={submit}>
        <div className="form-row e2e-settings-row">
          <Field
            label={t('Repository')}
            hint={
              loaded.projectRepo
                ? t('owner/name on GitHub. Empty: {repo}, the repository connected in the project’s GitHub settings, and it follows them.', { repo: loaded.projectRepo })
                : t('owner/name on GitHub. Empty: the repository connected in the project’s GitHub settings; with none, no test jobs.')
            }
          >
            <RepositoryInput projectKey={project.key} value={plain.repo} placeholder={loaded.projectRepo ?? 'acme/shop'} disabled={locked} onChange={(repo) => set({ repo })} />
          </Field>
          <Field label={t('Branch, tag or commit')} hint={t('What a job runs unless it names another. Empty: the repository’s default branch.')}>
            <BranchInput projectKey={project.key} savedRepo={loaded.repo ?? loaded.projectRepo} value={plain.ref} disabled={locked} onChange={(ref) => set({ ref })} />
          </Field>
        </div>
        {refused !== null ? (
          <RepoRefusal message={refused} disabled={busy || !admin} onKeep={() => save(true)} />
        ) : (
          unreachable !== null && <RepoUnreachableNote repo={unreachable} />
        )}
        <div className="form-row e2e-settings-row">
          <Field
            label={t('Directory of the suite')}
            hint={t('Optional. Runners find the suites on each branch themselves (a folder whose e2e.config.ts imports e2e); a folder here narrows the search to it where a branch has it. Pick one of the folders they found, or type another. Empty: the whole repository.')}
          >
            <FolderInput projectKey={project.key} value={plain.directory} disabled={locked} onChange={(directory) => set({ directory })} />
          </Field>
          <Field
            label={t('Install command')}
            hint={t('Empty: picked from the lockfile where the dependencies go: npm ci, pnpm install --frozen-lockfile, yarn install, bun install --frozen-lockfile; npm install without one.')}
          >
            <input className="input input-mono" value={plain.installCommand} placeholder={t('from the lockfile')} disabled={locked} onChange={(event) => set({ installCommand: event.target.value })} />
          </Field>
        </div>
        <div className="form-row e2e-settings-row">
          <Field label={t('Extra arguments for e2e run')}>
            <input className="input input-mono" value={plain.runArgs} placeholder="--workers 2" disabled={locked} onChange={(event) => set({ runArgs: event.target.value })} />
          </Field>
          <Field label={t('Stop a job after (minutes)')} hint={t('At most 240. An exploration whose own time limit and 15 minutes are longer gets those.')}>
            <input className="input input-number" type="number" min={1} max={240} value={plain.timeoutMinutes} disabled={locked} onChange={(event) => set({ timeoutMinutes: event.target.value })} />
          </Field>
          <Field
            label={t('Tests per verification run')}
            hint={t('Tests made from an exploration are verified in runs of this many, each signed in anew, so that a short-lived sign-in does not expire midway. 1 to 100; 10 by default.')}
          >
            <input className="input input-number" type="number" min={1} max={100} value={plain.scenarioBatchSize} disabled={locked} onChange={(event) => set({ scenarioBatchSize: event.target.value })} />
          </Field>
        </div>
        <div className="form-row e2e-settings-row">
          <Field label={t('Video')} hint={t('A recording lets people watch the test afterwards, step by step.')}>
            <select className="input" value={plain.video} disabled={locked} onChange={(event) => set({ video: event.target.value })}>
              {VIDEO_MODES.map(([mode, label]) => (
                <option key={mode} value={mode}>
                  {t(label)}
                </option>
              ))}
            </select>
          </Field>
          <Field label={t('Trace pages')}>
            <select className="input" value={plain.trace} disabled={locked} onChange={(event) => set({ trace: event.target.value })}>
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
            <input className="input input-mono" type="url" value={plain.appUrl} placeholder="https://staging.example.com" disabled={locked} onChange={(event) => set({ appUrl: event.target.value })} />
          </Field>
        </div>
        <div className="e2e-settings-group">
          <span className="field-label">{t('Variables')}</span>
          <span className="field-hint">{t('Plain values the suite reads from its environment, such as the address of the app under test.')}</span>
          <Variables rows={env} disabled={locked} onChange={setEnv} />
        </div>
        <div className="e2e-settings-group">
          <span className="field-label">{t('Secrets')}</span>
          <span className="field-hint">{t('Stored encrypted and never shown again. A runner receives them only when it takes a job of this project.')}</span>
          <Secrets stored={loaded.secretNames} former={loaded.formerAccountSecrets} changes={secrets} disabled={locked} onChange={setSecrets} />
        </div>
        <div className="e2e-settings-group">
          <span className="field-label">{t('Test accounts')}</span>
          <span className="field-hint">
            {t('What team-hub’s own suite signs in with where the repository has no e2e suite, or there is none. An exploration can start signed in as one; a setup test signs in first. The login is plain text: people, the model, the reports and traces see it. The password is stored encrypted for the account alone and never shown again; it is none of the secrets above.')}
          </span>
          <Accounts rows={accounts} disabled={locked} onChange={setAccounts} />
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
