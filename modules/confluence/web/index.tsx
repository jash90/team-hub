import { useState, type FormEvent } from 'react';

import { api } from '@/api.ts';
import type { ConfluenceHeldPage } from '@/bindings/ConfluenceHeldPage.ts';
import type { ConfluenceImport } from '@/bindings/ConfluenceImport.ts';
import type { ConfluenceImportMode } from '@/bindings/ConfluenceImportMode.ts';
import type { ConfluenceImportReport } from '@/bindings/ConfluenceImportReport.ts';
import type { ConfluenceRemoteSpace } from '@/bindings/ConfluenceRemoteSpace.ts';
import type { ConfluenceSettings } from '@/bindings/ConfluenceSettings.ts';
import type { ConfluenceTestResult } from '@/bindings/ConfluenceTestResult.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, ConfirmDialog, ErrorNote, Field, Picker, SettingsCard, SkeletonForm, SkeletonGroup, SkeletonText, Tag, attempt, toast, useBusy } from '@/components/ui.tsx';
import { formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import type { WebModule } from '@/modules.ts';
import { Link, navigate } from '@/router.tsx';
import { useRemote } from '@/session.tsx';

import { atlassianNote, reconnectNote } from './connection.ts';
import { polish } from './pl.ts';
import { importRequest, opensAtOnce, SPACE_KEY, suggestedKey, whileBusy } from './request.ts';
import './styles.css';

const BASE = '/api/m/confluence';

/** Pages whose edits made here were not sent, each with why. */
function Held({ title, pages, spaceKey, open }: { title: string; pages: ConfluenceHeldPage[]; spaceKey: string; open?: boolean }) {
  return (
    <details className="confluence-details" open={open}>
      <summary>{title}</summary>
      <ul>
        {pages.map((page) => (
          <li key={page.pageId}>
            <Link href={`/wiki/${spaceKey}/${page.pageId}`}>{page.title}</Link>: {translateServer(page.reason)}
          </li>
        ))}
      </ul>
    </details>
  );
}

/** What a run did, in numbers, with the pages that failed or are gone spelled out. */
function Report({ report }: { report: ConfluenceImportReport }) {
  // Reports stored before two-way sync have none of its fields.
  const pushed = report.pushed ?? 0;
  const conflicts = report.conflicts ?? [];
  const refused = report.refused ?? [];
  const createdRemote = report.createdRemote ?? 0;
  const trashed = report.trashed ?? 0;
  const nothing =
    report.created + report.updated + report.unchanged + report.skipped + report.failed.length + report.gone.length + pushed + conflicts.length + refused.length + createdRemote + trashed ===
    0;

  return (
    <div className="confluence-report">
      <div className="confluence-counts">
        <Tag tone={report.created > 0 ? 'green' : 'neutral'}>{t('{count} created', { count: report.created })}</Tag>
        <Tag tone={report.updated > 0 ? 'blue' : 'neutral'}>{t('{count} updated', { count: report.updated })}</Tag>
        <Tag>{t('{count} unchanged', { count: report.unchanged })}</Tag>
        <Tag title={t('Excluded pages with everything under them, and pages detached or deleted here')}>{t('{count} skipped', { count: report.skipped })}</Tag>
        {pushed > 0 && <Tag tone="green">{t('{count} sent to Confluence', { count: pushed })}</Tag>}
        {createdRemote > 0 && <Tag tone="green">{t('{count} created in Confluence', { count: createdRemote })}</Tag>}
        {trashed > 0 && <Tag tone="amber">{t('{count} moved to the Confluence trash', { count: trashed })}</Tag>}
        {conflicts.length > 0 && <Tag tone="red">{t('{count} in conflict', { count: conflicts.length })}</Tag>}
        {refused.length > 0 && <Tag tone="amber">{t('{count} not sent', { count: refused.length })}</Tag>}
        {report.gone.length > 0 && <Tag tone="amber">{t('{count} gone from Confluence', { count: report.gone.length })}</Tag>}
        {report.failed.length > 0 && <Tag tone="red">{t('{count} failed', { count: report.failed.length })}</Tag>}
        {nothing && <span className="muted">{t('The space has no pages.')}</span>}
      </div>
      {report.failed.length > 0 && (
        <details className="confluence-details" open>
          <summary>{t('Pages that could not be stored')}</summary>
          <ul>
            {report.failed.map((failure, index) => (
              <li key={index}>
                <strong>{failure.title || t('(no title)')}</strong>: {translateServer(failure.reason)}
              </li>
            ))}
          </ul>
        </details>
      )}
      {conflicts.length > 0 && <Held title={t('Pages changed both here and in Confluence (neither side was overwritten)')} pages={conflicts} spaceKey={report.wikiSpaceKey} open />}
      {refused.length > 0 && <Held title={t('Pages whose edits were not sent, or that were not created in Confluence')} pages={refused} spaceKey={report.wikiSpaceKey} open />}
      {report.gone.length > 0 && (
        <details className="confluence-details">
          <summary>{t('Pages Confluence no longer has (kept here as they are)')}</summary>
          <ul>
            {report.gone.map((page) => (
              <li key={page.pageId}>
                <Link href={`/wiki/${report.wikiSpaceKey}/${page.pageId}`}>{page.title}</Link>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

/** The import form while Confluence is asked for its spaces: the form's shape, and what is going on, since Confluence can take a while. */
function AskingForSpaces() {
  return (
    <SkeletonGroup label={t('Asking Confluence for its spaces…')}>
      <p className="muted" aria-hidden="true">
        {t('Asking Confluence for its spaces…')}
      </p>
      <SkeletonForm fields={4} />
    </SkeletonGroup>
  );
}

function Working({ text }: { text: string }) {
  return (
    <div className="confluence-working" role="status">
      <span className="pulse-dot" aria-hidden="true" />
      <span>
        <strong>{text}</strong> {t('Every page is fetched and converted inside this one request, so this can take a while for a large space. Keep this tab open.')}
      </span>
    </div>
  );
}

export function Connection({ settings, onSaved }: { settings: ConfluenceSettings; onSaved: (settings: ConfluenceSettings) => void }) {
  const [form, setForm] = useState({ baseUrl: settings.baseUrl, email: settings.email, token: '' });
  const [server, setServer] = useState({ baseUrl: '', token: '' });
  const [result, setResult] = useState<ConfluenceTestResult | null>(null);
  const [testing, setTesting] = useState(false);
  const [busy, run] = useBusy();
  const changed = form.baseUrl.trim() !== settings.baseUrl || form.email.trim() !== settings.email || form.token.trim() !== '';
  const note = atlassianNote(settings);
  const reconnect = reconnectNote(settings);

  function save(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      onSaved(await api.put<ConfluenceSettings>(`${BASE}/settings`, form));
      setForm({ ...form, token: '' });
      setResult(null);
    }, t('Saved'));
  }

  // Server and Data Center take an address and a personal access token without an e-mail; a Cloud
  // e-mail still stored would keep Confluence on the Atlassian connection, so it is cleared.
  function saveServer(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      const saved = await api.put<ConfluenceSettings>(`${BASE}/settings`, { baseUrl: server.baseUrl, email: '', token: server.token });

      onSaved(saved);
      setForm({ baseUrl: saved.baseUrl, email: saved.email, token: '' });
      setServer({ baseUrl: '', token: '' });
      setResult(null);
    }, t('Saved'));
  }

  async function test(): Promise<void> {
    setTesting(true);
    setResult(null);
    setResult((await attempt(() => api.post<ConfluenceTestResult>(`${BASE}/test`, {}))) ?? null);
    setTesting(false);
  }

  const answer = result && (
    <div className={result.ok ? 'confluence-answer confluence-answer-ok' : 'confluence-answer confluence-answer-failed'} role="status">
      <Icon name={result.ok ? 'check' : 'alert'} />
      <span>
        <strong>{result.ok ? t('It works.') : t('It does not work.')}</strong> {translateServer(result.message)}
      </span>
    </div>
  );

  // Confluence Cloud goes through the organization's Atlassian connection: no address or token to
  // enter for it. Confluence Server or Data Center can still be set up (Jira Cloud with Confluence
  // Data Center), and then takes precedence.
  if (note) {
    return (
      <SettingsCard title={t('Connection')}>
        <div className={note.ok ? 'confluence-answer confluence-answer-ok' : 'confluence-answer confluence-answer-failed'} role="status">
          <Icon name={note.ok ? 'check' : 'alert'} />
          <span>
            {t(note.phrase, note.values)} <Link href="/settings/atlassian">{t('Atlassian connection')}</Link>
          </span>
        </div>
        <div className="inline-form confluence-actions">
          <Button icon="play" disabled={testing || busy} onClick={() => void test()}>
            {testing ? t('Testing…') : t('Test connection')}
          </Button>
          {settings.tokenHint && (
            <Button
              variant="danger"
              disabled={busy}
              onClick={() => void run(async () => onSaved(await api.put<ConfluenceSettings>(`${BASE}/settings`, { baseUrl: settings.baseUrl, email: settings.email, clearToken: true })), t('Token removed'))}
            >
              {t('Remove the unused token')}
            </Button>
          )}
        </div>
        {answer}
        <details className="confluence-details">
          <summary>{t('Use Confluence Server or Data Center instead')}</summary>
          <form className="form" onSubmit={saveServer}>
            <p className="muted">{t('Once an address and a personal access token are saved, Confluence is reached there, not through the Atlassian connection.')}</p>
            <Field label={t('Confluence address')} hint={t('The address people open, with its context path.')}>
              <input className="input input-mono" value={server.baseUrl} placeholder="https://confluence.example.com" onChange={(event) => setServer({ ...server, baseUrl: event.target.value })} />
            </Field>
            <Field label={t('Personal access token')}>
              <input className="input input-mono" type="password" autoComplete="new-password" value={server.token} onChange={(event) => setServer({ ...server, token: event.target.value })} />
            </Field>
            <div className="inline-form confluence-actions">
              <Button variant="primary" type="submit" disabled={busy || server.baseUrl.trim() === '' || server.token.trim() === ''}>
                {t('Save')}
              </Button>
            </div>
          </form>
        </details>
      </SettingsCard>
    );
  }

  return (
    <SettingsCard
      title={t('Connection')}
      lead={t('The address and one token for the whole organization. The token is stored encrypted and never shown again; imports can read whatever its account can read in Confluence.')}
    >
      {reconnect ? (
        <div className="confluence-answer confluence-answer-failed" role="status">
          <Icon name="alert" />
          <span>
            {t(reconnect.phrase, reconnect.values)} <Link href="/settings/atlassian">{t('Atlassian connection')}</Link>
          </span>
        </div>
      ) : (
        settings.source === 'token' && (
          <p className="muted">
            {t("Confluence Cloud can go through the organization's Atlassian connection instead of an API token; once it is connected, the token is no longer used.")}{' '}
            <Link href="/settings/atlassian">{t('Atlassian connection')}</Link>
          </p>
        )
      )}
      <form className="form" onSubmit={save}>
        <Field label={t('Confluence address')} hint={t('Cloud: https://your-site.atlassian.net/wiki (with /wiki). Server and Data Center: the address people open, with its context path.')}>
          <input className="input input-mono" value={form.baseUrl} placeholder="https://example.atlassian.net/wiki" onChange={(event) => setForm({ ...form, baseUrl: event.target.value })} />
        </Field>
        <div className="form-row">
          <Field label={t('E-mail')} hint={t('Cloud: the e-mail of the account the API token belongs to. Leave empty for a personal access token (Server, Data Center).')}>
            <input className="input" type="email" autoComplete="off" value={form.email} onChange={(event) => setForm({ ...form, email: event.target.value })} />
          </Field>
          <Field label={t('Token')} hint={settings.tokenHint ? t('A token ending in {hint} is stored. Leave blank to keep it.', { hint: settings.tokenHint }) : t('No token is stored.')}>
            <input className="input input-mono" type="password" autoComplete="new-password" value={form.token} onChange={(event) => setForm({ ...form, token: event.target.value })} />
          </Field>
        </div>
        <div className="inline-form confluence-actions">
          <Button variant="primary" type="submit" disabled={busy || !changed}>
            {t('Save')}
          </Button>
          <Button icon="play" disabled={testing || busy || changed || !settings.configured} title={changed ? t('Save first: the test uses what is stored') : undefined} onClick={() => void test()}>
            {testing ? t('Testing…') : t('Test connection')}
          </Button>
          {settings.tokenHint && (
            <Button variant="danger" disabled={busy} onClick={() => void run(async () => onSaved(await api.put<ConfluenceSettings>(`${BASE}/settings`, { baseUrl: settings.baseUrl, email: settings.email, clearToken: true })), t('Token removed'))}>
              {t('Remove token')}
            </Button>
          )}
        </div>
        {answer}
      </form>
    </SettingsCard>
  );
}

function ImportForm({ onDone }: { onDone: () => void }) {
  const remote = useRemote(() => api.get<ConfluenceRemoteSpace[]>(`${BASE}/spaces`), []);
  const [spaceKey, setSpaceKey] = useState<string | null>(null);
  const [target, setTarget] = useState('');
  const [rootPageId, setRootPageId] = useState('');
  const [exclude, setExclude] = useState('');
  const [running, setRunning] = useState(false);
  const [report, setReport] = useState<ConfluenceImportReport | null>(null);
  const targetKey = target || suggestedKey(spaceKey);

  async function submit(event: FormEvent): Promise<void> {
    event.preventDefault();
    setRunning(true);
    setReport(null);

    const done = await attempt(() =>
      api.post<ConfluenceImportReport>(
        `${BASE}/import`,
        importRequest(spaceKey ?? '', targetKey, null, {
          rootPageId,
          exclude: exclude
            .split('\n')
            .map((line) => line.trim())
            .filter(Boolean),
        }),
      ),
    );

    setRunning(false);

    if (done) {
      setReport(done);
      toast(t('Import finished'));
      onDone();
    }
  }

  return (
    <SettingsCard
      title={t('Import a space')}
      lead={t('Copies the pages of a Confluence space into a knowledge base space as a read-only mirror. Running it again later brings the copy up to date.')}
      action={
        <Button size="sm" icon="refresh" disabled={remote.loading || running} onClick={() => void remote.reload()}>
          {t('Reload spaces')}
        </Button>
      }
    >
      {remote.error && <ErrorNote message={remote.error} />}
      {!remote.data && !remote.error && <AskingForSpaces />}
      {remote.data && (
        <form className="form" onSubmit={(event) => void submit(event)}>
          <fieldset className="confluence-fields" disabled={running}>
            <div className="form-row">
              <Field label={t('Confluence space')}>
                <Picker
                  value={spaceKey}
                  disabled={running}
                  placeholder={t('Choose a space…')}
                  options={remote.data.map((space) => ({ value: space.key as string | null, label: `${space.name} (${space.key})` }))}
                  onChange={(key) => {
                    setSpaceKey(key);
                    setTarget('');
                  }}
                />
              </Field>
              <Field label={t('Into the space with the key')} hint={t('Created if it does not exist. 2–10 letters and digits. A space that is not a Confluence import is never overwritten.')}>
                <input className="input input-mono" maxLength={10} value={targetKey} placeholder="DOCS" onChange={(event) => setTarget(event.target.value.toUpperCase().replace(/[^A-Z0-9]/g, ''))} />
              </Field>
            </div>
            <Field label={t('Only under the page with this id (optional)')} hint={t('The number in the address of the page in Confluence. Empty imports the whole space.')}>
              <input className="input input-mono confluence-short" inputMode="numeric" value={rootPageId} onChange={(event) => setRootPageId(event.target.value)} />
            </Field>
            <Field label={t('Leave out (optional)')} hint={t('One page per line, by title or by id. Everything under such a page is left out too.')}>
              <textarea className="input" rows={3} value={exclude} onChange={(event) => setExclude(event.target.value)} />
            </Field>
          </fieldset>
          <div className="inline-form confluence-actions">
            <Button variant="primary" type="submit" icon="download" disabled={running || !spaceKey || !SPACE_KEY.test(targetKey)}>
              {running ? t('Importing…') : t('Import')}
            </Button>
          </div>
          {running && <Working text={t('Importing {key}…', { key: spaceKey ?? '' })} />}
          {report && (
            <div className="confluence-result">
              <p>
                {t('Imported into')} <Link href={`/wiki/${report.wikiSpaceKey}`}>{report.wikiSpaceKey}</Link>:
              </p>
              <Report report={report} />
            </div>
          )}
        </form>
      )}
    </SettingsCard>
  );
}

function Imports({ imports, reload }: { imports: ConfluenceImport[]; reload: () => Promise<void> }) {
  const [syncing, setSyncing] = useState<string | null>(null);
  const [switching, setSwitching] = useState<string | null>(null);
  // The space whose tie to Confluence an owner is about to let go of.
  const [releasing, setReleasing] = useState<ConfluenceImport | null>(null);

  async function setTwoWay(key: string, twoWay: boolean): Promise<void> {
    setSwitching(key);

    const changed = await attempt(() => api.put<ConfluenceImport>(`${BASE}/imports/${key}/two-way`, { twoWay }));

    if (changed) {
      toast(twoWay ? t('Two-way sync is on for {key}; pages open for editing at the next sync', { key }) : t('Two-way sync is off for {key}', { key }));
    }

    await reload();
    setSwitching(null);
  }

  async function sync(key: string): Promise<void> {
    setSyncing(key);

    const report = await attempt(() => api.post<ConfluenceImportReport>(`${BASE}/imports/${key}/sync`, {}));

    if (report) {
      toast(t('{key} is up to date', { key }));
    }

    await reload();
    setSyncing(null);
  }

  return (
    <SettingsCard
      title={t('Imported spaces')}
      lead={t('A sync fetches the space again: new pages are added, changed ones get a new version, unchanged and detached ones are left alone. With two-way sync, edits made here go to Confluence first, only on top of the version they started from.')}
    >
      {imports.length === 0 && <p className="muted">{t('Nothing has been imported yet.')}</p>}
      {releasing && (
        <ConfirmDialog
          title={t('Let go of Confluence for {key}?', { key: releasing.wikiSpaceKey })}
          body={t('The space and its pages stay here as ordinary ones that anybody who may edit them can edit, and nothing is read from Confluence or sent there again. This cannot be undone.')}
          confirm={t('Let go of Confluence')}
          danger
          onClose={() => setReleasing(null)}
          onConfirm={async () => {
            const key = releasing.wikiSpaceKey;
            const left = await attempt(() => api.post<ConfluenceImport[]>(`${BASE}/imports/${key}/release`, {}));

            setReleasing(null);

            if (left) {
              toast(t('{key} no longer has any tie to Confluence', { key }));
            }

            await reload();
          }}
        />
      )}
      {syncing && <Working text={t('Syncing {key}…', { key: syncing })} />}
      {imports.map((entry) => (
        <div key={entry.wikiSpaceKey} className="confluence-import">
          <div className="confluence-import-head">
            <span className="project-badge">{entry.wikiSpaceKey}</span>
            <Link href={`/wiki/${entry.wikiSpaceKey}`} className="confluence-import-name">
              {entry.wikiSpaceName}
            </Link>
            <span className="muted">
              {t('from the Confluence space {key}', { key: entry.spaceKey })}
              {entry.rootPageId && ` · ${t('under page {id}', { id: entry.rootPageId })}`}
              {entry.exclude.length > 0 && ` · ${t('leaving out: {list}', { list: entry.exclude.join(', ') })}`}
            </span>
            <span className="filter-spacer" />
            <Button size="sm" icon="refresh" disabled={syncing !== null} onClick={() => void sync(entry.wikiSpaceKey)}>
              {syncing === entry.wikiSpaceKey ? t('Syncing…') : t('Sync now')}
            </Button>
            <Button size="sm" disabled={syncing !== null || switching !== null} title={t('Keep the space as an ordinary one, with no tie to Confluence')} onClick={() => setReleasing(entry)}>
              {t('Let go of Confluence')}
            </Button>
          </div>
          <p className="muted confluence-import-when">
            {entry.lastRunAt ? (
              <span title={formatDateTime(entry.lastRunAt)}>{t('Last synced {when}', { when: timeAgo(entry.lastRunAt) })}</span>
            ) : (
              t('Never synced')
            )}
            {entry.baseUrl && ` · ${entry.baseUrl}`}
          </p>
          <label className="check confluence-two-way">
            <input type="checkbox" checked={entry.twoWay} disabled={switching !== null || syncing !== null} onChange={(event) => void setTwoWay(entry.wikiSpaceKey, event.target.checked)} />
            <span>{t('Two-way sync: pages can be edited here, and a sync sends the edits to Confluence. Pages Confluence formats in ways the wiki cannot keep, or with attachments, stay read-only. Moves and renames are not sent.')}{' '}
              {t('Pages made here are created in Confluence under the page they sit under; a page deleted here goes to the Confluence trash only when the person deleting it asks for that.')}</span>
          </label>
          {entry.lastReport && <Report report={entry.lastReport} />}
        </div>
      ))}
    </SettingsCard>
  );
}

function AdminSettings() {
  const settings = useRemote(() => api.get<ConfluenceSettings>(`${BASE}/settings`), []);
  const imports = useRemote(() => api.get<ConfluenceImport[]>(`${BASE}/imports`), [], (event) => event.kind === 'confluence.imported' || event.kind === 'confluence.released');

  if (!settings.data) {
    return settings.error ? <ErrorNote message={settings.error} /> : <SkeletonForm fields={4} />;
  }

  return (
    <>
      <Connection settings={settings.data} onSaved={settings.set} />
      {settings.data.configured ? (
        <ImportForm
          key={`${settings.data.source}|${settings.data.atlassianState}|${settings.data.siteUrl}|${settings.data.baseUrl}|${settings.data.email}|${settings.data.tokenHint}`}
          onDone={() => void imports.reload()}
        />
      ) : (
        <SettingsCard title={t('Import a space')}>
          <p className="muted">{t('Connect the organization to Atlassian, or store the address and a token above first.')}</p>
        </SettingsCard>
      )}
      {imports.error && <ErrorNote message={imports.error} />}
      {imports.data && <Imports imports={imports.data} reload={imports.reload} />}
    </>
  );
}

type NewSpaceProps = { onClose: () => void; onBusy: (busy: boolean) => void };

/** The New space dialog's way from Confluence: the connection is checked first. */
function NewFromConfluence({ onClose, onBusy }: NewSpaceProps) {
  const settings = useRemote(() => api.get<ConfluenceSettings>(`${BASE}/settings`), []);

  if (!settings.data) {
    return settings.error ? <ErrorNote message={settings.error} /> : <SkeletonText lines={2} label={t('Asking Confluence…')} />;
  }

  if (!settings.data.configured) {
    return (
      <div className="confluence-new">
        <p>{t('Confluence is not connected yet: connect the organization to Atlassian, or store an address and a token in the Confluence settings first.')}</p>
        <Button
          onClick={() => {
            onClose();
            navigate('/settings/confluence');
          }}
        >
          {t('Connect Confluence')}
        </Button>
      </div>
    );
  }

  return <NewFromConfluenceSpace onClose={onClose} onBusy={onBusy} />;
}

function NewFromConfluenceSpace({ onClose, onBusy }: NewSpaceProps) {
  const remote = useRemote(() => api.get<ConfluenceRemoteSpace[]>(`${BASE}/spaces`), []);
  const [spaceKey, setSpaceKey] = useState<string | null>(null);
  const [target, setTarget] = useState('');
  const [mode, setMode] = useState<ConfluenceImportMode>('copy');
  const [running, setRunning] = useState(false);
  // What an import that left pages out did, shown before the space opens.
  const [report, setReport] = useState<ConfluenceImportReport | null>(null);
  const targetKey = target || suggestedKey(spaceKey);

  function open(key: string): void {
    onClose();
    navigate(`/wiki/${key}`);
  }

  // The dialog keeps its other ways and its closing locked while the import runs.
  function busy(value: boolean): void {
    setRunning(value);
    onBusy(value);
  }

  async function submit(event: FormEvent): Promise<void> {
    event.preventDefault();

    const done = await whileBusy(busy, () => attempt(() => api.post<ConfluenceImportReport>(`${BASE}/import`, importRequest(spaceKey ?? '', targetKey, mode))));

    if (!done) {
      return;
    }

    if (opensAtOnce(done)) {
      toast(done.tie === 'released' ? t('{key} is copied from Confluence', { key: done.wikiSpaceKey }) : t('{key} is kept in sync with Confluence', { key: done.wikiSpaceKey }));
      open(done.wikiSpaceKey);

      return;
    }

    setReport(done);
  }

  if (report) {
    return (
      <div className="confluence-new">
        {report.tie === 'kept' && (
          <p>{t('Some pages could not be copied, so the space stays tied to Confluence: sync it in the Confluence settings to bring them, then let go of Confluence there.')}</p>
        )}
        <Report report={report} />
        <div className="inline-form">
          <Button variant="primary" onClick={() => open(report.wikiSpaceKey)}>
            {t('Open the space')}
          </Button>
        </div>
      </div>
    );
  }

  return (
    <form className="form confluence-new" onSubmit={(event) => void submit(event)}>
      {remote.error && <ErrorNote message={remote.error} />}
      {!remote.data && !remote.error && <AskingForSpaces />}
      {remote.data && (
        <fieldset className="confluence-fields" disabled={running}>
          <div className="form-row">
            <Field label={t('Confluence space')}>
              <Picker
                value={spaceKey}
                disabled={running}
                placeholder={t('Choose a space…')}
                options={remote.data.map((space) => ({ value: space.key as string | null, label: `${space.name} (${space.key})` }))}
                onChange={(key) => {
                  setSpaceKey(key);
                  setTarget('');
                }}
              />
            </Field>
            <Field label={t('Key')} hint={t('Of the new space: 2–10 letters and digits, starting with a letter.')}>
              <input className="input input-mono" maxLength={10} value={targetKey} placeholder="DOCS" onChange={(event) => setTarget(event.target.value.toUpperCase().replace(/[^A-Z0-9]/g, ''))} />
            </Field>
          </div>
          <div className="template-choices" role="radiogroup" aria-label={t('Afterwards')}>
            <strong>{t('Afterwards')}</strong>
            <label className="template-choice">
              <input type="radio" name="confluence-mode" checked={mode === 'copy'} onChange={() => setMode('copy')} />
              <span>
                <strong>{t('Copy once')}</strong>
                <span className="muted">{t('When the pages are copied, the space has no tie to Confluence: its pages are ordinary ones, and nothing is read from there or sent there again.')}</span>
              </span>
            </label>
            <label className="template-choice">
              <input type="radio" name="confluence-mode" checked={mode === 'sync'} onChange={() => setMode('sync')} />
              <span>
                <strong>{t('Keep in sync')}</strong>
                <span className="muted">
                  {t('Two-way sync: pages can be edited here, and a sync in the Confluence settings sends the edits there and brings its changes here. Pages Confluence formats in ways the wiki cannot keep stay read-only.')}
                </span>
              </span>
            </label>
          </div>
        </fieldset>
      )}
      <div className="inline-form">
        <Button variant="primary" type="submit" icon="download" disabled={running || !spaceKey || !SPACE_KEY.test(targetKey)}>
          {mode === 'copy' ? t('Copy {key} from Confluence', { key: spaceKey ?? '' }) : t('Import {key} and keep it in sync', { key: spaceKey ?? '' })}
        </Button>
      </div>
      {running && <Working text={t('Importing {key}…', { key: spaceKey ?? '' })} />}
    </form>
  );
}

const confluenceModule: WebModule = {
  id: 'confluence',
  settings: [{ id: 'confluence', label: () => 'Confluence', adminOnly: true, render: () => <AdminSettings /> }],
  newSpace: {
    label: () => t('From Confluence'),
    description: () => t('A space of Confluence’s with its page tree, copied once or kept in sync.'),
    adminOnly: true,
    render: ({ onClose, onBusy }) => <NewFromConfluence onClose={onClose} onBusy={onBusy} />,
  },
  polish,
};

export default confluenceModule;
