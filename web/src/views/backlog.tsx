import { Fragment, useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';

import { api, errorMessage } from '../api.ts';
import type { Backlog } from '../bindings/Backlog.ts';
import type { IssueRow } from '../bindings/IssueRow.ts';
import type { Project } from '../bindings/Project.ts';
import type { Sprint } from '../bindings/Sprint.ts';
import { useIssueDrag, type DropSpot } from '../components/dnd.ts';
import { Icon } from '../components/icon.tsx';
import { IssueLine, canEdit } from '../components/issue-bits.tsx';
import { Button, ConfirmDialog, Empty, ErrorNote, Menu, Skeleton, SkeletonGroup, SkeletonRows, Tag, attempt, toast, useBusy } from '../components/ui.tsx';
import { epicTypesKey, loadEpics } from '../epics.ts';
import { countOf, formatDate, t } from '../i18n/index.ts';
import { ISSUES_PACE, changesIssues, useProject, useRemote, useStored } from '../session.tsx';
import { EPIC_ZONE, EpicsPanel, NO_EPIC } from './backlog/epics-panel.tsx';
import { ReadinessBar, RefineKeys, RefineTable, gapsOf, type Gap } from './backlog/refine-table.tsx';
import { SprintDialog } from './backlog/sprint-dialog.tsx';
import { CompleteSprintDialog, FilterBar, epicOf, matchesFilter, type IssueFilter } from './board.tsx';
import { BulkDialog } from './search/dialogs.tsx';


function points(issues: IssueRow[]): number {
  return issues.reduce((sum, issue) => sum + (issue.points ?? 0), 0);
}

/** Up to this width the Epics panel lies over the list, not beside it (`.backlog-layout`). */
const OVER_LIST = '(max-width: 960px)';

/** Selects or clears every issue of a section at once; half-ticked when only some are selected. */
function SectionCheck({ keys, selected, label, onChange }: { keys: string[]; selected: string[]; label: string; onChange: (keys: string[]) => void }) {
  const box = useRef<HTMLInputElement>(null);
  const picked = keys.filter((key) => selected.includes(key)).length;
  const all = keys.length > 0 && picked === keys.length;

  useEffect(() => {
    if (box.current) {
      box.current.indeterminate = picked > 0 && !all;
    }
  }, [picked, all]);

  return (
    <label className="check-target">
      <input
        ref={box}
        type="checkbox"
        className="backlog-check"
        checked={all}
        disabled={keys.length === 0}
        aria-label={label}
        onChange={() => onChange(all ? selected.filter((key) => !keys.includes(key)) : [...selected, ...keys.filter((key) => !selected.includes(key))])}
      />
    </label>
  );
}

function QuickAdd({ project, sprintId, onBoard, parentKey, onDone }: { project: Project; sprintId: number | null; onBoard?: boolean; parentKey?: string; onDone: () => void }) {
  const [summary, setSummary] = useState('');
  const [busy, run] = useBusy();

  function submit(event: FormEvent): void {
    event.preventDefault();

    if (!summary.trim()) {
      return;
    }

    void run(async () => {
      const created = await api.post<IssueRow>('/api/issues', { projectKey: project.key, summary, sprintId, parentKey });

      // It is created, whatever becomes of this: entered once more, it would be there twice.
      if (onBoard) {
        await attempt(() => api.post(`/api/issues/${created.key}/move`, { onBoard }));
      }

      setSummary('');
      onDone();
    });
  }

  return (
    <form className="quick-add" onSubmit={submit}>
      <Icon name="plus" size={14} />
      <input className="input input-inline" placeholder={parentKey ? t('What needs to be done? Enter adds it here, in {epic}', { epic: parentKey }) : t('What needs to be done? Enter adds it here')} value={summary} disabled={busy} onChange={(event) => setSummary(event.target.value)} />
    </form>
  );
}

export function BacklogView() {
  const project = useProject();
  const editable = canEdit(project);
  const backlog = useRemote(
    () => api.get<Backlog>(`/api/projects/${project.key}/backlog`),
    [project.key],
    (event) => event.projectId === project.id && changesIssues(event),
    ISSUES_PACE,
  );
  const [filter, setFilter] = useState<IssueFilter>({ text: '', assignees: [], unassigned: false });
  const [folded, setFolded] = useStored<number[]>(`backlog-folded:${project.key}`, []);
  const [dialog, setDialog] = useState<{ kind: 'start' | 'edit' | 'complete' | 'delete'; sprint: Sprint } | null>(null);
  const drag = useIssueDrag((key, spot) => void move(key, spot));
  const all = useMemo(() => [...(backlog.data?.sprints.flatMap((entry) => entry.issues) ?? []), ...(backlog.data?.board ?? []), ...(backlog.data?.backlog ?? [])], [backlog.data]);
  // Issues ticked for a change at once, across sprints, the board and the backlog.
  const [selected, setSelected] = useState<string[]>([]);
  const [bulk, setBulk] = useState(false);
  // The Epics panel, and the epic it narrows the backlog to: a key, NO_EPIC, or null for all.
  const hasEpics = project.types.some((type) => type.level === 'epic');
  // Over the list it would push every issue below the first screen, so there it opens when asked for.
  const [showEpics, setShowEpics] = useStored(`backlog-epics:${project.key}`, !window.matchMedia(OVER_LIST).matches);
  const [epicChoice, setEpicChoice] = useState<string | null>(null);
  const [epicName, setEpicName] = useState<string | null>(null);
  const chooseEpic = useCallback((choice: string | null, summary?: string) => {
    setEpicChoice(choice);
    setEpicName(summary ?? null);
  }, []);
  // The table, for filling in what issues lack, is where the backlog opens; the list is for
  // ordering and planning by dragging. A choice once made is kept per project.
  const [layout, setLayout] = useStored<'list' | 'table'>(`backlog-layout:${project.key}`, 'table');
  const table = layout === 'table';
  const [gap, setGap] = useState<Gap | null>(null);
  const epics = useRemote(() => (table && hasEpics ? loadEpics(project, { open: true }) : Promise.resolve([])), [project.key, epicTypesKey(project), table, hasEpics]);
  const panelOn = hasEpics && showEpics;
  // An issue moved elsewhere or deleted meanwhile is no longer selected.
  const chosen = useMemo(() => selected.filter((key) => all.some((issue) => issue.key === key)), [selected, all]);

  useEffect(() => {
    setSelected([]);
    chooseEpic(null);
    setGap(null);
  }, [project.key, chooseEpic]);

  // Over the list the panel hides what choosing an epic did: the page goes to the note that says it.
  const epicNote = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (epicChoice !== null && window.matchMedia(OVER_LIST).matches) {
      epicNote.current?.scrollIntoView({ block: 'start' });
    }
  }, [epicChoice]);

  /** Puts an issue in an epic (or in none), with a way back. */
  async function setEpic(key: string, epic: string | null): Promise<void> {
    const issue = all.find((candidate) => candidate.key === key);

    if (!issue || issue.parentKey === epic) {
      return;
    }

    if (project.types.find((type) => type.id === issue.typeId)?.level !== 'standard') {
      toast(t('Only stories, tasks and bugs can be in an epic.'), 'error');

      return;
    }

    const before = issue.parentKey;

    try {
      await api.patch(`/api/issues/${key}`, { parentKey: epic });
    } catch (error) {
      toast(errorMessage(error), 'error');

      return;
    }

    toast(epic ? t('{key} is now in {epic}', { key, epic }) : t('{key} is no longer in an epic', { key }), 'info', {
      label: t('Undo'),
      run: () => void attempt(() => api.patch(`/api/issues/${key}`, { parentKey: before })).then(() => backlog.reload()),
    });
    await backlog.reload();
  }

  async function move(key: string, spot: DropSpot): Promise<void> {
    if (spot.zone.startsWith(EPIC_ZONE)) {
      await setEpic(key, spot.zone.slice(EPIC_ZONE.length) || null);

      return;
    }

    const current = backlog.data;
    const moved = all.find((issue) => issue.key === key);

    if (!current || !moved) {
      return;
    }

    // A kanban board has no sprints to plan: what is moved there keeps the one it may have.
    const sprintId = current.board ? moved.sprintId : spot.zone === 'backlog' ? null : Number(spot.zone);
    const wasOnBoard = current.board?.some((issue) => issue.key === key);
    const onBoard = current.board ? spot.zone === 'board' : undefined;
    const place = (issues: IssueRow[], here: boolean) => {
      const without = issues.filter((issue) => issue.key !== key);

      if (!here) {
        return without;
      }

      const index = spot.beforeKey ? without.findIndex((issue) => issue.key === spot.beforeKey) : -1;
      const at = index === -1 ? without.length : index;

      return [...without.slice(0, at), { ...moved, sprintId }, ...without.slice(at)];
    };

    backlog.set({
      sprints: current.sprints.map((entry) => ({ ...entry, issues: place(entry.issues, entry.sprint.id === sprintId) })),
      board: current.board && place(current.board, onBoard === true),
      backlog: place(current.backlog, spot.zone === 'backlog'),
    });

    await attempt(() =>
      api.post(`/api/issues/${key}/move`, {
        sprintId: sprintId === moved.sprintId ? undefined : sprintId,
        onBoard: onBoard === wasOnBoard ? undefined : onBoard,
        afterKey: spot.afterKey,
        beforeKey: spot.beforeKey,
      }),
    );
    await backlog.reload();
  }

  if (backlog.error && !backlog.data) {
    return <ErrorNote message={backlog.error} />;
  }

  // First load only: on a reload the old data stays on screen (see `components/ui/skeleton.tsx`).
  if (!backlog.data) {
    return (
      <div className="view">
        <header className="view-head">
          <div>
            <h1>{t('Backlog')}</h1>
          </div>
        </header>
        <SkeletonGroup className="backlog-main">
          {[3, 6].map((rows) => (
            <section key={rows} className="backlog-section">
              <header className="backlog-head">
                <Skeleton width={140} height={14} />
              </header>
              <SkeletonRows rows={rows} />
            </section>
          ))}
        </SkeletonGroup>
      </div>
    );
  }

  const data = backlog.data;
  const kanban = project.boardMode === 'kanban';
  // Finished work is on the board only: moved to the backlog, it would be nowhere.
  const movable = (issue: IssueRow) => editable && (!data.board || doneCount(project, [issue]) === 0);
  const activeExists = data.sprints.some((entry) => entry.sprint.state === 'active');

  // What the filter bar and the chosen epic leave; the rows, the section boxes and "Select all" go by it.
  const inEpic = (issue: IssueRow) => !panelOn || epicChoice === null || (epicOf(issue, all)[0] ?? NO_EPIC) === epicChoice;
  const lacks = (issue: IssueRow) => !table || gap === null || gapsOf(project, issue, hasEpics).includes(gap);
  const shows = (issue: IssueRow) => matchesFilter(issue, filter) && inEpic(issue) && lacks(issue);
  const visibleKeys = (issues: IssueRow[]) => issues.filter(shows).map((issue) => issue.key);
  const addInto = panelOn && epicChoice ? epicChoice : undefined;
  const toggle = (key: string) => setSelected(chosen.includes(key) ? chosen.filter((other) => other !== key) : [...chosen, key]);
  const sectionCheck = (issues: IssueRow[], name: string) =>
    editable && <SectionCheck keys={visibleKeys(issues)} selected={chosen} label={t('Select every issue in {name}', { name })} onChange={setSelected} />;

  function rows(zone: string, issues: IssueRow[], name: string) {
    const visible = issues.filter(shows);

    if (table) {
      return visible.length > 0 ? (
        <RefineTable project={project} issues={visible} epics={epics.data ?? []} hasEpics={hasEpics} narrow={panelOn} editable={editable} name={name} selected={chosen} onToggle={toggle} onChanged={backlog.reload} />
      ) : (
        <div className="backlog-empty muted">{issues.length === 0 ? t('Nothing here yet.') : gap ? t('Nothing is missing here.') : t('Nothing matches the filter.')}</div>
      );
    }

    return (
      <div className={drag.spot?.zone === zone ? 'backlog-rows backlog-target' : 'backlog-rows'} {...(editable ? drag.zone(zone) : {})}>
        {visible.map((issue) => (
          <Fragment key={issue.key}>
            {drag.lineBefore(zone, issue.key) && <div className="drop-line" />}
            <div className={['backlog-row', drag.dragging === issue.key ? 'card-dragging' : '', chosen.includes(issue.key) ? 'backlog-row-selected' : ''].join(' ')} {...drag.item(issue.key, movable(issue))}>
              {editable && (
                <label className="check-target">
                  <input type="checkbox" className="backlog-check" checked={chosen.includes(issue.key)} aria-label={t('Select {key}', { key: issue.key })} onChange={() => toggle(issue.key)} />
                </label>
              )}
              <IssueLine issue={issue} project={project} hideEpic={panelOn && Boolean(epicChoice)} />
              {data.board && movable(issue) && (
                <Button size="sm" onClick={() => void attempt(() => api.post(`/api/issues/${issue.key}/move`, { onBoard: zone !== 'board' })).then(() => backlog.reload())}>
                  {zone === 'board' ? t('Move to backlog') : t('Move to board')}
                </Button>
              )}
            </div>
          </Fragment>
        ))}
        {drag.lineBefore(zone, null) && <div className="drop-line" />}
        {visible.length === 0 && <div className="backlog-empty muted">{issues.length === 0 ? t('Drag issues here, or add one below.') : t('Nothing matches the filter.')}</div>}
      </div>
    );
  }

  return (
    <div className={chosen.length > 0 ? 'view view-selecting' : 'view'}>
      <header className="view-head">
        <div>
          <h1>{t('Backlog')}</h1>
          <p className="muted">{table ? t('What issues still lack before they can be started. Fill it in here, without opening them.') : data.board ? t('Only what is put on the board shows there; everything else waits here.') : kanban ? t('Issues waiting in statuses that are not on the board. Move one to a board status to start it.') : t('Drag issues to order them and to plan sprints.')}</p>
        </div>
        <div className="view-head-side">
          <div className="segmented" role="group" aria-label={t('Layout')}>
            <button type="button" className={table ? 'is-on' : ''} aria-pressed={table} onClick={() => setLayout('table')}>
              <Icon name="layers" size={14} />
              {t('Table')}
            </button>
            <button type="button" className={table ? '' : 'is-on'} aria-pressed={!table} onClick={() => setLayout('list')}>
              <Icon name="list" size={14} />
              {t('List')}
            </button>
          </div>
          {hasEpics && (
            <Button icon="flag" className={showEpics ? 'is-on' : ''} aria-pressed={showEpics} onClick={() => setShowEpics(!showEpics)}>
              {t('Epics')}
            </Button>
          )}
          {!kanban && editable && (
            <Button icon="plus" onClick={() => void attempt(() => api.post(`/api/projects/${project.key}/sprints`, {}), t('Sprint created')).then(() => backlog.reload())}>
              {t('Create sprint')}
            </Button>
          )}
        </div>
      </header>

      <FilterBar issues={all} filter={filter} onChange={setFilter} />
      {table && <ReadinessBar project={project} issues={all.filter((issue) => matchesFilter(issue, filter) && inEpic(issue))} hasEpics={hasEpics} gap={gap} onGap={setGap} />}

      {chosen.length > 0 && (
        <div className="selection-bar" role="region" aria-label={t('Selected issues')}>
          <strong>{t('{count} selected', { count: chosen.length })}</strong>
          <Button size="sm" variant="primary" onClick={() => setBulk(true)}>
            {t('Change selected…')}
          </Button>
          <Button size="sm" variant="ghost" onClick={() => setSelected(visibleKeys(all))}>
            {t('Select all')}
          </Button>
          <Button size="sm" variant="ghost" icon="x" onClick={() => setSelected([])}>
            {t('Clear selection')}
          </Button>
        </div>
      )}

      <div className={panelOn ? 'backlog-layout' : undefined}>
        {panelOn && <EpicsPanel project={project} editable={editable} choice={epicChoice} onChoose={chooseEpic} drag={drag} onHide={() => setShowEpics(false)} />}
        <div className="backlog-main">
          {panelOn && epicChoice !== null && (
            <div ref={epicNote} className="epic-filter-note" role="status">
              <Icon name="flag" />
              <span>{epicChoice === NO_EPIC ? t('Showing issues without epic') : t('Showing issues in {epic}', { epic: epicName ?? epicChoice })}</span>
              <span className="muted">{countOf(all.filter(shows).length, 'issue', 'issues')}</span>
              <span className="filter-spacer" />
              <Button size="sm" variant="ghost" icon="x" onClick={() => chooseEpic(null)}>
                {t('Show all issues')}
              </Button>
            </div>
          )}
          {data.sprints.map(({ sprint, issues }) => {
            const isFolded = folded.includes(sprint.id);

            return (
              <section key={sprint.id} className="backlog-section">
                <header className="backlog-head">
                  {!isFolded && sectionCheck(issues, sprint.name)}
                  <button type="button" className="fold" aria-expanded={!isFolded} onClick={() => setFolded(isFolded ? folded.filter((id) => id !== sprint.id) : [...folded, sprint.id])}>
                    <Icon name={isFolded ? 'chevronRight' : 'chevronDown'} />
                    <strong>{sprint.name}</strong>
                  </button>
                  {sprint.state === 'active' && <Tag tone="blue">{t('active')}</Tag>}
                  {sprint.startDate && (
                    <span className="muted">
                      {formatDate(sprint.startDate)} – {formatDate(sprint.endDate)}
                    </span>
                  )}
                  <span className="muted">
                    {countOf(issues.length, 'issue', 'issues')} · {countOf(points(issues), 'pt', 'pts')}
                  </span>
                  <span className="filter-spacer" />
                  {editable && sprint.state === 'future' && (
                    <Button size="sm" variant="primary" disabled={activeExists || issues.length === 0} title={activeExists ? t('Another sprint is still running') : undefined} onClick={() => setDialog({ kind: 'start', sprint })}>
                      {t('Start sprint')}
                    </Button>
                  )}
                  {editable && sprint.state === 'active' && (
                    <Button size="sm" onClick={() => setDialog({ kind: 'complete', sprint })}>
                      {t('Complete sprint')}
                    </Button>
                  )}
                  {editable && (
                    <Menu
                      label={t('Sprint actions')}
                      items={[
                        { label: t('Edit sprint'), icon: 'edit', onSelect: () => setDialog({ kind: 'edit', sprint }) },
                        { label: t('Delete sprint'), icon: 'trash', danger: true, onSelect: () => setDialog({ kind: 'delete', sprint }) },
                      ]}
                    />
                  )}
                </header>
                {sprint.goal && !isFolded && <p className="backlog-goal muted">{sprint.goal}</p>}
                {!isFolded && rows(String(sprint.id), issues, sprint.name)}
                {!isFolded && editable && <QuickAdd project={project} sprintId={sprint.id} parentKey={addInto} onDone={() => void backlog.reload()} />}
              </section>
            );
          })}

          {data.board && (
            <section className="backlog-section">
              <header className="backlog-head">
                {sectionCheck(data.board, t('Board'))}
                <strong>{t('Board')}</strong>
                <span className="muted">
                  {countOf(data.board.length, 'issue', 'issues')} · {countOf(points(data.board), 'pt', 'pts')}
                </span>
              </header>
              {rows('board', data.board, t('Board'))}
              {editable && <QuickAdd project={project} sprintId={null} onBoard parentKey={addInto} onDone={() => void backlog.reload()} />}
            </section>
          )}

          <section className="backlog-section">
            <header className="backlog-head">
              {sectionCheck(data.backlog, t('Backlog'))}
              <strong>{t('Backlog')}</strong>
              <span className="muted">
                {countOf(data.backlog.length, 'issue', 'issues')} · {countOf(points(data.backlog), 'pt', 'pts')}
              </span>
            </header>
            {data.backlog.length === 0 && data.sprints.length === 0 && !data.board ? <Empty icon="list" title={t('The backlog is empty')} /> : rows('backlog', data.backlog, t('Backlog'))}
            {editable && <QuickAdd project={project} sprintId={null} parentKey={addInto} onDone={() => void backlog.reload()} />}
          </section>
          {table && <RefineKeys hasEpics={hasEpics} />}
        </div>
      </div>

      {bulk && (
        <BulkDialog
          keys={chosen}
          project={project}
          projects={1}
          levels={all.filter((issue) => chosen.includes(issue.key)).flatMap((issue) => project.types.find((type) => type.id === issue.typeId)?.level ?? [])}
          onClose={() => setBulk(false)}
          onDone={(refused) => {
            setSelected(refused ?? []);
            void backlog.reload();
          }}
        />
      )}
      {dialog && (dialog.kind === 'start' || dialog.kind === 'edit') && <SprintDialog sprint={dialog.sprint} start={dialog.kind === 'start'} onClose={() => setDialog(null)} onDone={() => void backlog.reload()} />}
      {dialog?.kind === 'complete' && (
        <CompleteSprintDialog
          sprint={dialog.sprint}
          project={project}
          done={doneCount(project, data.sprints.find((entry) => entry.sprint.id === dialog.sprint.id)?.issues ?? [])}
          open={(data.sprints.find((entry) => entry.sprint.id === dialog.sprint.id)?.issues.length ?? 0) - doneCount(project, data.sprints.find((entry) => entry.sprint.id === dialog.sprint.id)?.issues ?? [])}
          onClose={() => setDialog(null)}
          onDone={() => void backlog.reload()}
        />
      )}
      {dialog?.kind === 'delete' && (
        <ConfirmDialog
          title={t('Delete {name}?', { name: dialog.sprint.name })}
          body={t('Its issues go back to the backlog.')}
          confirm={t('Delete sprint')}
          danger
          onClose={() => setDialog(null)}
          onConfirm={async () => {
            await api.del(`/api/sprints/${dialog.sprint.id}`);
            await backlog.reload();
          }}
        />
      )}
    </div>
  );
}

function doneCount(project: Project, issues: IssueRow[]): number {
  const done = new Set(project.statuses.filter((status) => status.category === 'done').map((status) => status.id));

  return issues.filter((issue) => done.has(issue.statusId)).length;
}
