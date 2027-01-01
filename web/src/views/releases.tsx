import { useEffect, useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { IssueRow } from '../bindings/IssueRow.ts';
import type { Version } from '../bindings/Version.ts';
import { localDay } from '../calendar.ts';
import { Icon } from '../components/icon.tsx';
import { IssueLine, canEdit } from '../components/issue-bits.tsx';
import { Markdown } from '../components/markdown.tsx';
import { Button, ConfirmDialog, Dialog, Empty, Field, Menu, ErrorNote, Picker, ProgressBar, SkeletonRows, SkeletonText, Tag, attempt, copyText, toast, useBusy } from '../components/ui.tsx';
import { countOf, formatDate, t } from '../i18n/index.ts';
import { ISSUES_PACE, changesIssues, useLivePace, useProject, useProjectReload, useRemote, useStored } from '../session.tsx';
import { DEFAULT_RELEASE_SORT, readReleaseSort, sortVersions, type ReleaseSort, type ReleaseSortKey } from './releases-sort.ts';

type Open = { kind: 'new' } | { kind: 'edit' | 'release' | 'notes' | 'delete'; version: Version };

export function ReleasesView() {
  const project = useProject();
  const reload = useProjectReload();
  const editable = canEdit(project);
  const [dialog, setDialog] = useState<Open | null>(null);
  const [showReleased, setShowReleased] = useStored(`releases-all:${project.key}`, true);
  const [storedSort, setSort] = useStored<ReleaseSort>(`releases-sort:${project.key}`, DEFAULT_RELEASE_SORT);
  const sort = readReleaseSort(storedSort);
  const [expanded, setExpanded] = useState<number | null>(null);
  const versions = sortVersions(
    project.versions.filter((version) => !version.archived && (showReleased || !version.released)),
    sort,
  );
  useFreshCounts(project.id, reload);

  /** An archived version leaves this page, and no other shows it: the way back is here. */
  async function archive(version: Version): Promise<void> {
    const set = (archived: boolean) => attempt(() => api.patch(`/api/versions/${version.id}`, { archived }));

    if ((await set(true)) !== undefined) {
      toast(t('“{name}” is archived', { name: version.name }), 'info', { label: t('Undo'), run: () => void set(false).then(reload) });
    }

    await reload();
  }

  const today = localDay();

  return (
    <div className="view releases-view">
      <header className="view-head">
        <div>
          <h1>{t('Releases')}</h1>
          <p className="muted">{t('Versions gather the issues that ship together.')}</p>
        </div>
        <div className="view-head-side">
          <label className="check">
            <input type="checkbox" checked={showReleased} onChange={(event) => setShowReleased(event.target.checked)} />
            <span>{t('Show released')}</span>
          </label>
          <label className="inline-field">
            <span className="muted">{t('Sort by')}</span>
            <Picker
              value={sort.key}
              options={[
                { value: 'release' as ReleaseSortKey, label: t('Release date') },
                { value: 'name' as ReleaseSortKey, label: t('Name') },
                { value: 'start' as ReleaseSortKey, label: t('Start date') },
              ]}
              onChange={(key) => setSort({ ...sort, key })}
              align="end"
            />
          </label>
          <Button size="sm" title={t('Reverse the order')} onClick={() => setSort({ ...sort, direction: sort.direction === 'asc' ? 'desc' : 'asc' })}>
            {sort.direction === 'asc' ? t('Ascending') : t('Descending')}
          </Button>
          {editable && (
            <Button variant="primary" icon="plus" onClick={() => setDialog({ kind: 'new' })}>
              {t('New version')}
            </Button>
          )}
        </div>
      </header>

      {versions.length === 0 && <Empty icon="rocket" title={t('No versions yet')} />}

      {versions.map((version) => {
        const late = !version.released && version.releaseDate !== null && version.releaseDate < today;

        return (
          <section key={version.id} className="panel release">
            <header className="release-head">
              <button type="button" className="fold" onClick={() => setExpanded(expanded === version.id ? null : version.id)} aria-expanded={expanded === version.id}>
                <Icon name={expanded === version.id ? 'chevronDown' : 'chevronRight'} />
                <strong className="release-name">{version.name}</strong>
              </button>
              {version.released ? <Tag tone="green">{t('released')}</Tag> : late ? <Tag tone="red">{t('overdue')}</Tag> : <Tag tone="blue">{t('unreleased')}</Tag>}
              <span className="muted">{version.releaseDate ? formatDate(version.releaseDate) : t('no date')}</span>
              <span className="release-description muted">{version.description}</span>
              <span className="filter-spacer" />
              <span className="release-progress">
                <ProgressBar done={version.counts.done} inProgress={version.counts.inProgress} total={version.counts.total} />
                <span className="muted">
                  {version.counts.done}/{version.counts.total}
                </span>
              </span>
              <Button size="sm" onClick={() => setDialog({ kind: 'notes', version })}>
                {t('Release notes')}
              </Button>
              {editable && !version.released && (
                <Button size="sm" variant="primary" onClick={() => setDialog({ kind: 'release', version })}>
                  {t('Release')}
                </Button>
              )}
              {editable && (
                <Menu
                  label={t('Version actions')}
                  items={[
                    { label: t('Edit'), icon: 'edit', onSelect: () => setDialog({ kind: 'edit', version }) },
                    ...(version.released
                      ? [{ label: t('Mark as unreleased'), icon: 'refresh' as const, onSelect: () => void attempt(() => api.post(`/api/versions/${version.id}/release`, { released: false })).then(reload) }]
                      : []),
                    { label: t('Archive'), icon: 'folder', onSelect: () => void archive(version) },
                    { label: t('Delete'), icon: 'trash', danger: true, onSelect: () => setDialog({ kind: 'delete', version }) },
                  ]}
                />
              )}
            </header>
            {expanded === version.id && <VersionIssues version={version} />}
          </section>
        );
      })}

      {dialog && (dialog.kind === 'new' || dialog.kind === 'edit') && <VersionDialog version={dialog.kind === 'edit' ? dialog.version : null} onClose={() => setDialog(null)} />}
      {dialog?.kind === 'release' && <ReleaseDialog version={dialog.version} onClose={() => setDialog(null)} />}
      {dialog?.kind === 'notes' && <NotesDialog version={dialog.version} onClose={() => setDialog(null)} />}
      {dialog?.kind === 'delete' && (
        <ConfirmDialog
          title={t('Delete {name}?', { name: dialog.version.name })}
          body={t('Issues keep everything except their fix version.')}
          confirm={t('Delete')}
          danger
          onClose={() => setDialog(null)}
          onConfirm={async () => {
            await api.del(`/api/versions/${dialog.version.id}`);
            await reload();
          }}
        />
      )}
    </div>
  );
}

/**
 * A version's counts come with the project, which reloads on its own only when the configuration
 * changes. An issue that gets or loses a version, or changes status, alters them too, here or on
 * the board a moment ago: reload on entry and on every issue change in the project.
 */
function useFreshCounts(projectId: number, reload: () => Promise<void>): void {
  useEffect(() => {
    void reload();
    // Once per visit of the view; the live events below cover the rest.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useLivePace((event) => event.projectId === projectId && changesIssues(event), () => void reload(), ISSUES_PACE);
}

function VersionIssues({ version }: { version: Version }) {
  const project = useProject();
  const issues = useRemote(
    () => api.get<{ issues: IssueRow[] }>(`/api/search?limit=200&q=${encodeURIComponent(`project = ${project.key} AND version = "${version.name}" ORDER BY status, rank`)}`).then((result) => result.issues),
    [version.id],
    (event) => event.projectId === project.id && changesIssues(event),
    ISSUES_PACE,
  );

  if (issues.error && !issues.data) {
    return <ErrorNote message={issues.error} />;
  }

  if (!issues.data) {
    return <SkeletonRows rows={3} />;
  }

  return <div className="release-issues">{issues.data.length === 0 ? <p className="muted panel-empty">{t('No issues have this fix version yet.')}</p> : issues.data.map((issue) => <IssueLine key={issue.id} issue={issue} project={project} />)}</div>;
}

function VersionDialog({ version, onClose }: { version: Version | null; onClose: () => void }) {
  const project = useProject();
  const reload = useProjectReload();
  const [form, setForm] = useState({ name: version?.name ?? '', description: version?.description ?? '', startDate: version?.startDate ?? '', releaseDate: version?.releaseDate ?? '' });
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      if (version) {
        await api.patch(`/api/versions/${version.id}`, form);
      } else {
        await api.post(`/api/projects/${project.key}/versions`, form);
      }

      await reload();
      onClose();
    });
  }

  return (
    <Dialog
      title={version ? t('Edit version') : t('New version')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="version-form" disabled={busy || !form.name.trim()}>
            {t('Save')}
          </Button>
        </>
      }
    >
      <form id="version-form" className="form" onSubmit={submit}>
        <Field label={t('Name')}>
          <input className="input" autoFocus required value={form.name} placeholder="1.2.0" onChange={(event) => setForm({ ...form, name: event.target.value })} />
        </Field>
        <Field label={t('Description')}>
          <input className="input" value={form.description} onChange={(event) => setForm({ ...form, description: event.target.value })} />
        </Field>
        <div className="form-row">
          <Field label={t('Starts')}>
            <input className="input" type="date" value={form.startDate} onChange={(event) => setForm({ ...form, startDate: event.target.value })} />
          </Field>
          <Field label={t('Release date')}>
            <input className="input" type="date" value={form.releaseDate} onChange={(event) => setForm({ ...form, releaseDate: event.target.value })} />
          </Field>
        </div>
      </form>
    </Dialog>
  );
}

function ReleaseDialog({ version, onClose }: { version: Version; onClose: () => void }) {
  const project = useProject();
  const reload = useProjectReload();
  const others = project.versions.filter((candidate) => !candidate.released && !candidate.archived && candidate.id !== version.id);
  const open = version.counts.total - version.counts.done;
  const [moveTo, setMoveTo] = useState<number | null>(open > 0 ? (others[0]?.id ?? null) : null);
  const [busy, run] = useBusy();

  return (
    <Dialog
      title={t('Release {name}', { name: version.name })}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button
            variant="primary"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                await api.post(`/api/versions/${version.id}/release`, { released: true, moveTo });
                await reload();
                onClose();
              }, t('Version released'))
            }
          >
            {t('Release')}
          </Button>
        </>
      }
    >
      <div className="form">
        <p>
          <strong>{countOf(version.counts.done, 'issue', 'issues')}</strong> {t('finished')}, <strong>{countOf(open, 'issue', 'issues')}</strong> {t('not finished')}.
        </p>
        {open > 0 && (
          <Field label={t('Unfinished issues')}>
            <Picker value={moveTo} options={[...others.map((candidate) => ({ value: candidate.id as number | null, label: t('Move to {name}', { name: candidate.name }) })), { value: null, label: t('Leave them in this version') }]} onChange={setMoveTo} />
          </Field>
        )}
      </div>
    </Dialog>
  );
}

function NotesDialog({ version, onClose }: { version: Version; onClose: () => void }) {
  const notes = useRemote(() => api.get<{ markdown: string }>(`/api/versions/${version.id}/notes`), [version.id]);

  return (
    <Dialog
      title={t('Release notes')}
      onClose={onClose}
      wide
      footer={
        <>
          <Button icon="copy" disabled={!notes.data} onClick={() => void copyText(notes.data?.markdown ?? '')}>
            {t('Copy Markdown')}
          </Button>
          <Button variant="primary" onClick={onClose}>
            {t('Close')}
          </Button>
        </>
      }
    >
      {notes.data ? <Markdown text={notes.data.markdown} /> : notes.error ? <ErrorNote message={notes.error} /> : <SkeletonText lines={6} />}
    </Dialog>
  );
}
