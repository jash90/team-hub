import { useEffect, useMemo, useState } from 'react';

import { api, query as toQuery } from '../../api.ts';
import type { QueryFieldInfo } from '../../bindings/QueryFieldInfo.ts';
import type { SavedFilter } from '../../bindings/SavedFilter.ts';
import type { SearchResult } from '../../bindings/SearchResult.ts';
import { Icon } from '../../components/icon.tsx';
import { PRIORITIES } from '../../components/issue-bits.tsx';
import { NoProjects } from '../../components/no-projects.tsx';
import { Button, Empty, ErrorNote, Menu, SkeletonTable } from '../../components/ui.tsx';
import { countOf, t } from '../../i18n/index.ts';
import { translateServer } from '../../i18n/server.ts';
import { navigate, setParam, usePath, useSearchParams } from '../../router.tsx';
import { ISSUES_PACE, changesIssues, useRemote, useSession } from '../../session.tsx';
import { TimeSheet } from '../planning/time.tsx';
import { Restricted } from '../planning/restricted.tsx';
import { Planning, views, Widgets } from '../planning/view.tsx';
import { ResultsBoard } from './board.tsx';
import { BulkDialog, SaveFilterDialog } from './dialogs.tsx';
import { QueryBar } from './query-bar.tsx';
import { chipsQuery, type Chips } from './query.ts';
import { ResultsTable, useProjects } from './results.tsx';

const PAGE = 50;

/** How many rows the last list was opened to: Back returns to a place among them. */
let shown = { query: '', limit: PAGE };

export function SearchView({ scoped }: { scoped?: boolean }) {
  const params = useSearchParams();
  if (params.get('view') === 'my-time') {
    return <div className="view">
      <header className="view-head"><h1>{t('Timesheet')}</h1>
        <Button onClick={() => setParam('view', null)}>{t('Back to search')}</Button>
      </header>
      <TimeSheet />
    </div>;
  }
  return <SearchResults scoped={scoped} />;
}

function SearchResults({ scoped }: { scoped?: boolean }) {
  const { boot, user, userById } = useSession();
  const path = usePath();
  const params = useSearchParams();
  const requested = params.get('view') ?? 'table';
  const mode = Object.hasOwn(views, requested) ? requested : 'table';
  const scope = scoped ? (path.split('/')[2]?.toUpperCase() ?? null) : null;
  const startChips: Chips = { status: '', assignee: scoped ? '' : 'me', type: '', priority: '' };
  const initial = params.get('q') ?? chipsQuery(scope, startChips, '');
  const [text, setText] = useState(initial);
  const [ran, setRan] = useState(initial);
  const [advanced, setAdvanced] = useState(params.get('q') !== null);
  const [chips, setChips] = useState<Chips>(startChips);
  const [words, setWords] = useState('');
  const [limit, setLimit] = useState(() => (shown.query === initial ? shown.limit : PAGE));
  const [selected, setSelected] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);
  const [bulk, setBulk] = useState(false);

  const result = useRemote(() => api.get<SearchResult>(`/api/search${toQuery({ q: ran, limit })}`), [ran], changesIssues, ISSUES_PACE);
  const fields = useRemote(() => api.get<QueryFieldInfo[]>('/api/search/fields'), []);
  const filters = useRemote(() => api.get<SavedFilter[]>('/api/filters'), []);
  const issues = result.data?.issues ?? [];
  const projects = useProjects(useMemo(() => Array.from(new Set(issues.map((issue) => issue.projectId))), [issues]));

  // More rows are added under those on the screen. As a dependency the limit would clear the list first
  // and leave the reader at its top.
  useEffect(() => {
    const more = limit > PAGE && (shown.query !== ran || shown.limit !== limit);
    shown = { query: ran, limit };

    if (more) {
      void result.reload();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [limit]);

  // A link to this page with another query (a saved filter, the quick search) takes over.
  useEffect(() => {
    const fromUrl = params.get('q');

    if (fromUrl !== null && fromUrl !== ran) {
      setText(fromUrl);
      setRan(fromUrl);
      setAdvanced(true);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [params.get('q')]);

  function run(next: string): void {
    setLimit(PAGE);
    setSelected([]);
    setRan(next);
    setParam('q', next, { replace: true });
  }

  function applyChips(next: Chips, nextWords: string): void {
    setChips(next);
    setWords(nextWords);
    const built = chipsQuery(scope, next, nextWords);
    setText(built);
    run(built);
  }

  function exportCsv(): void {
    const header = ['Key', 'Summary', 'Status', 'Type', 'Priority', 'Assignee', 'Points', 'Updated'];
    const lines = issues.map((issue) => {
      const project = projects.get(issue.projectId);

      return [
        issue.key,
        issue.summary,
        project?.statuses.find((status) => status.id === issue.statusId)?.name ?? '',
        project?.types.find((type) => type.id === issue.typeId)?.name ?? '',
        PRIORITIES.find((priority) => priority.value === issue.priority)?.name ?? '',
        userById(issue.assigneeId)?.name ?? '',
        issue.points ?? '',
        issue.updatedAt,
      ]
        .map((cell) => `"${String(cell).replace(/"/g, '""')}"`)
        .join(',');
    });
    const blob = new Blob([`﻿${[header.join(','), ...lines].join('\n')}`], { type: 'text/csv;charset=utf-8' });
    const link = document.createElement('a');

    link.href = URL.createObjectURL(blob);
    link.download = 'issues.csv';
    link.click();
    URL.revokeObjectURL(link.href);
  }

  if (requested === 'restricted') return <Restricted scope={scope} />;

  const error = result.data?.error ?? null;

  return (
    <div className={selected.length > 0 ? 'view view-selecting' : 'view'}>
      <header className="view-head">
        <div>
          <h1>{scoped ? t('Issues') : t('Search')}</h1>
        </div>
        <div className="view-head-side">
          {(filters.data?.length ?? 0) > 0 && (
            <Menu
              label={t('Saved filters')}
              align="end"
              items={(filters.data ?? []).map((filter) => ({ label: filter.ownerId === user.id ? filter.name : `${filter.name} · ${userById(filter.ownerId)?.name ?? ''}`, icon: 'star' as const, onSelect: () => navigate(`/search${toQuery({ q: filter.query, view: mode, widgets: params.get('widgets') })}`) }))}
            >
              <Icon name="star" /> {t('Saved filters')}
            </Menu>
          )}
          <Button icon="clock" onClick={() => setParam('view', 'my-time')}>{t('My time')}</Button>
          <Button onClick={() => setParam('view', 'restricted')}>{t('Restricted tasks')}</Button>
          <Button icon="star" onClick={() => setSaving(true)}>
            {t('Save filter')}
          </Button>
          <Button icon="download" disabled={issues.length === 0} onClick={exportCsv}>
            CSV
          </Button>
        </div>
      </header>

      <QueryBar advanced={advanced} setAdvanced={setAdvanced} text={text} setText={setText} error={error !== null} run={run} chips={chips} words={words} setWords={setWords} applyChips={applyChips} fields={fields} />

      {error && <ErrorNote message={`${translateServer(error.message)} (${t('at character {position}', { position: error.position + 1 })})`} />}
      {result.error && <ErrorNote message={result.error} />}
      {!result.data && !result.error && <SkeletonTable rows={8} columns={6} />}

      {result.data && !error && (
        <>
          <div className="result-bar">
            <span className="muted">{issues.length < result.data.total ? t('Showing {shown} of {total}', { shown: issues.length, total: result.data.total }) : countOf(result.data.total, 'issue', 'issues')}</span>
            <div className="inline-form">
              <select className="input" aria-label={t('View')} value={mode} onChange={(event) => {
                setSelected([]);
                setParam('view', event.target.value);
              }}>
                {Object.entries(views).map(([id, title]) => <option key={id} value={id}>{t(title)}</option>)}
              </select>
            </div>
          </div>
          {selected.length > 0 && (
            <div className="selection-bar" role="region" aria-label={t('Selected issues')}>
              <strong>{t('{count} selected', { count: selected.length })}</strong>
              <Button size="sm" variant="primary" onClick={() => setBulk(true)}>
                {t('Change selected…')}
              </Button>
              <Button size="sm" variant="ghost" icon="x" onClick={() => setSelected([])}>
                {t('Clear selection')}
              </Button>
            </div>
          )}
          {issues.length === 0 && boot.projects.length === 0 && <NoProjects />}
          {issues.length === 0 && boot.projects.length > 0 && <Empty icon="search" title={t('No issues match')} />}
          {issues.length > 0 && (mode === 'widgets' ? <Widgets issues={issues} projects={projects} query={ran} /> :
            mode === 'board' ? <ResultsBoard issues={issues} projects={projects} reload={result.reload} /> :
            mode === 'time' ? <TimeSheet items={issues} /> :
            mode !== 'table' ? <Planning key={mode} mode={mode} issues={issues} projects={projects} /> :
            <ResultsTable issues={issues} projects={projects} selected={selected} setSelected={setSelected} />
          )}
          {issues.length < result.data.total && issues.length < 500 && (
            <div className="row-center">
              <Button onClick={() => setLimit(limit + PAGE * 2)}>{t('Show more')}</Button>
            </div>
          )}
        </>
      )}

      {saving && <SaveFilterDialog query={ran} onClose={() => setSaving(false)} onDone={() => void filters.reload()} existing={filters.data?.filter((filter) => filter.ownerId === user.id) ?? []} />}
      {bulk && (
        <BulkDialog
          keys={selected}
          projects={boot.projects.length}
          onClose={() => setBulk(false)}
          onDone={(refused) => {
            if (refused) {
              setSelected(refused);
            }
            void result.reload();
          }}
          project={Array.from(projects.values()).find((project) => selected.every((key) => key.startsWith(`${project.key}-`)))}
          levels={issues.filter((issue) => selected.includes(issue.key)).flatMap((issue) => projects.get(issue.projectId)?.types.find((type) => type.id === issue.typeId)?.level ?? [])}
        />
      )}
    </div>
  );
}
