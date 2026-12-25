// The backlog as a table for refinement: what each issue still lacks before it can be started
// (an estimate, a person, an epic), counted above the table and filled in its cells, by
// mouse or from the keyboard, without opening the issue.

import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';

import { api } from '../../api.ts';
import type { IssueRow } from '../../bindings/IssueRow.ts';
import type { Project } from '../../bindings/Project.ts';
import { Icon } from '../../components/icon.tsx';
import { IssueKey, PriorityPicker, TypeIcon, UserPicker, openIssue } from '../../components/issue-bits.tsx';
import { Picker, attempt, toast, type Option } from '../../components/ui.tsx';
import { t } from '../../i18n/index.ts';

export type Gap = 'estimate' | 'assignee' | 'epic';

const GAPS: Gap[] = ['estimate', 'assignee', 'epic'];

const POINTS = [1, 2, 3, 5, 8, 13, 21];

/** The estimates a digit key sets at once. */
const DIGITS = ['1', '2', '3', '5', '8'];

function isDone(project: Project, issue: IssueRow): boolean {
  return project.statuses.find((status) => status.id === issue.statusId)?.category === 'done';
}

/** What an unfinished issue still lacks; finished work lacks nothing. */
export function gapsOf(project: Project, issue: IssueRow, hasEpics: boolean): Gap[] {
  if (isDone(project, issue)) {
    return [];
  }

  return GAPS.filter((gap) => (gap === 'estimate' ? issue.points === null : gap === 'assignee' ? issue.assigneeId === null : hasEpics && issue.parentKey === null));
}

function gapLabel(gap: Gap, count: number): string {
  return gap === 'estimate' ? t('{count} without estimate', { count }) : gap === 'assignee' ? t('{count} unassigned', { count }) : t('{count} without epic', { count });
}

type BarProps = {
  project: Project;
  /** The issues the other filters leave. */
  issues: IssueRow[];
  hasEpics: boolean;
  gap: Gap | null;
  onGap: (gap: Gap | null) => void;
};

/** How much of the backlog is ready to start, and buttons that show only what lacks one thing. */
export function ReadinessBar({ project, issues, hasEpics, gap, onGap }: BarProps) {
  const open = issues.filter((issue) => !isDone(project, issue));
  const ready = open.filter((issue) => gapsOf(project, issue, hasEpics).length === 0).length;
  const shown = GAPS.filter((candidate) => candidate !== 'epic' || hasEpics);
  const width = open.length > 0 ? `${(ready / open.length) * 100}%` : '0%';

  return (
    <div className="readiness" role="group" aria-label={t('Readiness')}>
      <div className="readiness-sum" title={hasEpics ? t('Ready means estimated, assigned and in an epic.') : t('Ready means estimated and assigned.')}>
        <strong>{t('{ready} of {total}', { ready, total: open.length })}</strong>
        <span className="muted">{t('ready to start')}</span>
      </div>
      <div className="readiness-bar" aria-hidden="true">
        <span style={{ width }} />
      </div>
      <span className="filter-spacer" />
      {shown.map((candidate) => {
        const count = open.filter((issue) => gapsOf(project, issue, hasEpics).includes(candidate)).length;
        const on = gap === candidate;

        return (
          <button key={candidate} type="button" className={on ? 'readiness-gap is-on' : 'readiness-gap'} aria-pressed={on} disabled={count === 0 && !on} onClick={() => onGap(on ? null : candidate)}>
            {on && <Icon name="filter" size={14} />}
            {gapLabel(candidate, count)}
          </button>
        );
      })}
    </div>
  );
}

/** An empty cell: says what is missing and that a click fills it in. */
function Missing({ label }: { label: string }) {
  return (
    <span className="refine-missing">
      <Icon name="plus" size={12} />
      {label}
    </span>
  );
}

type TableProps = {
  project: Project;
  issues: IssueRow[];
  /** The project's open epics, offered in the Epic column. */
  epics: IssueRow[];
  hasEpics: boolean;
  /** Beside the Epics panel: narrower columns, the priority as its icon only. */
  narrow?: boolean;
  editable: boolean;
  /** The section's name, for screen readers. */
  name: string;
  selected: string[];
  onToggle: (key: string) => void;
  onChanged: () => Promise<void>;
};

export function RefineTable({ project, issues, epics, hasEpics, narrow, editable, name, selected, onToggle, onChanged }: TableProps) {
  // The row that Tab reaches; the arrows move it.
  const [active, setActive] = useState(0);
  const current = Math.min(active, Math.max(issues.length - 1, 0));
  const body = useRef<HTMLTableSectionElement>(null);
  // A change made from the keyboard keeps the keyboard in the table, even when the row it was
  // made on leaves it (a filter for what is missing no longer keeps a row that has it).
  const refocus = useRef<{ key: string; index: number } | null>(null);
  const issuesRef = useRef(issues);
  issuesRef.current = issues;

  useEffect(() => {
    const wanted = refocus.current;
    const focused = document.activeElement;

    // Never taken from a picker that is open or from another control the person went to.
    if (!wanted || (focused && focused !== document.body && !body.current?.contains(focused))) {
      return;
    }

    const rows = Array.from(body.current?.children ?? []) as HTMLElement[];
    const index = issues.findIndex((issue) => issue.key === wanted.key);

    // The row is still there: the change may not have come back yet, so it keeps the keyboard
    // and stays in mind until it leaves the table.
    if (index >= 0) {
      if (focused !== rows[index]) {
        rows[index]?.focus();
      }

      return;
    }

    refocus.current = null;
    const next = Math.min(wanted.index, rows.length - 1);
    setActive(next);
    rows[next]?.focus();
  }, [issues]);

  /** Saves a change and reloads; says whether it was saved (a failure has shown its error). */
  async function change(key: string, patch: Record<string, unknown>): Promise<boolean> {
    const saved = await attempt(async () => {
      await api.patch(`/api/issues/${key}`, patch);

      return true;
    });

    await onChanged();
    // The reloaded rows are on the screen by the next frame.
    await new Promise((resolve) => requestAnimationFrame(resolve));

    // Back with the change and still in the table: the row no longer needs keeping in mind.
    if (refocus.current?.key === key && issuesRef.current.some((issue) => issue.key === key)) {
      refocus.current = null;
    }

    return saved === true;
  }

  /** A digit key sets the estimate at once, so it says so, with a way back. */
  async function estimate(issue: IssueRow, points: number): Promise<void> {
    const before = issue.points;

    if (!(await change(issue.key, { points }))) {
      return;
    }

    toast(t('{key}: estimate {points}', { key: issue.key, points }), 'info', {
      label: t('Undo'),
      run: () => void change(issue.key, { points: before }),
    });
  }

  function onKey(event: KeyboardEvent<HTMLTableRowElement>, index: number, issue: IssueRow): void {
    // Keys typed in a picker or on a button in the row are theirs.
    if (event.target !== event.currentTarget || event.metaKey || event.ctrlKey || event.altKey) {
      return;
    }

    const rows = event.currentTarget.parentElement?.children;
    const press = (cell: string) => {
      event.currentTarget.querySelector<HTMLButtonElement>(`[data-cell="${cell}"] button`)?.click();
      // The picker opens on the next render; its chosen option then takes the keyboard.
      requestAnimationFrame(() => document.querySelector<HTMLElement>('.picker-filter, .picker-panel [aria-selected="true"], .picker-panel .picker-option')?.focus());
    };
    const key = event.key.toLowerCase();

    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      refocus.current = null;
      const next = Math.min(Math.max(index + (event.key === 'ArrowDown' ? 1 : -1), 0), issues.length - 1);
      setActive(next);
      (rows?.[next] as HTMLElement | undefined)?.focus();
    } else if (event.key === 'Enter') {
      event.preventDefault();
      openIssue(issue.key);
    } else if (event.key === ' ' && editable) {
      event.preventDefault();
      onToggle(issue.key);
    } else if (editable && !isDone(project, issue) && (key === 'e' || key === 'a' || key === 'p' || key === 'g')) {
      event.preventDefault();
      refocus.current = { key: issue.key, index };
      press(key === 'e' ? 'points' : key === 'a' ? 'assignee' : key === 'p' ? 'priority' : 'epic');
    } else if (editable && !isDone(project, issue) && DIGITS.includes(event.key)) {
      event.preventDefault();
      refocus.current = { key: issue.key, index };
      void estimate(issue, Number(event.key));
    }
  }

  const epicOptions = (issue: IssueRow): Option<string | null>[] => {
    const own = issue.parentKey && !epics.some((epic) => epic.key === issue.parentKey) ? [{ value: issue.parentKey as string | null, label: `${issue.parentKey} ${issue.parentSummary ?? ''}` }] : [];

    return [{ value: null, label: t('None') }, ...own, ...epics.map((epic) => ({ value: epic.key as string | null, label: `${epic.key} ${epic.summary}` }))];
  };

  const pointOptions = (issue: IssueRow): Option<number | null>[] => {
    const values = issue.points !== null && !POINTS.includes(issue.points) ? [...POINTS, issue.points].sort((a, b) => a - b) : POINTS;

    return [{ value: null, label: t('None') }, ...values.map((value) => ({ value: value as number | null, label: String(value) }))];
  };

  // The column fits a key like WEB-1234; a longer one would run into the title.
  const longest = Math.max(...issues.map((issue) => issue.key.length));

  return (
    <div className="refine-scroll">
      <table className={narrow ? 'refine-table refine-narrow' : 'refine-table'} aria-label={t('Issues in {name}', { name })}>
        <thead>
          <tr>
            {editable && <th className="refine-check" aria-label={t('Select')} />}
            <th className="refine-type" aria-label={t('Type')} />
            <th className="refine-key" style={longest > 8 ? { width: `calc(${longest}ch + 16px)` } : undefined}>
              {t('Key')}
            </th>
            <th>{t('Summary')}</th>
            {hasEpics && <th className="refine-epic">{t('Epic')}</th>}
            <th className="refine-priority" title={t('Priority')}>
              {t('Priority')}
            </th>
            <th className="refine-points">{t('Estimate')}</th>
            <th className="refine-assignee">{t('Assignee')}</th>
          </tr>
        </thead>
        <tbody ref={body}>
          {issues.map((issue, index) => {
            const done = isDone(project, issue);
            const type = project.types.find((candidate) => candidate.id === issue.typeId);
            const canChange = editable && !done;
            const empty = (label: string): ReactNode => (canChange ? <Missing label={label} /> : <span className="muted">—</span>);

            return (
              <tr
                key={issue.key}
                tabIndex={index === current ? 0 : -1}
                className={[selected.includes(issue.key) ? 'is-selected' : '', done ? 'is-done' : ''].join(' ')}
                onFocus={(event) => {
                  // The person went to another row: the one changed before is let go.
                  if (refocus.current && refocus.current.key !== issue.key) {
                    refocus.current = null;
                  }

                  if (event.target === event.currentTarget) {
                    setActive(index);
                  }
                }}
                onKeyDown={(event) => onKey(event, index, issue)}
              >
                {editable && (
                  <td className="refine-check">
                    <label className="check-target">
                      <input type="checkbox" className="backlog-check" checked={selected.includes(issue.key)} aria-label={t('Select {key}', { key: issue.key })} onChange={() => onToggle(issue.key)} />
                    </label>
                  </td>
                )}
                <td className="refine-type">
                  <TypeIcon type={type} />
                </td>
                <td className="refine-key">
                  <IssueKey issue={issue} done={done} />
                </td>
                <td className="refine-summary">
                  <button type="button" className="refine-summary-button" title={issue.summary} onClick={() => openIssue(issue.key)}>
                    <span>{issue.summary}</span>
                  </button>
                </td>
                {hasEpics && (
                  <td className="refine-epic" data-cell="epic">
                    <Picker
                      value={issue.parentKey}
                      options={epicOptions(issue)}
                      onChange={(parentKey) => void change(issue.key, { parentKey })}
                      variant="inline"
                      label={t('Epic of {key}', { key: issue.key })}
                      disabled={!canChange}
                      display={issue.parentKey ? <span className="epic-chip">{issue.parentSummary ?? issue.parentKey}</span> : empty(t('Epic'))}
                    />
                  </td>
                )}
                <td className="refine-priority" data-cell="priority">
                  <PriorityPicker value={issue.priority} onChange={(priority) => void change(issue.key, { priority })} variant="inline" disabled={!canChange} />
                </td>
                <td className="refine-points" data-cell="points">
                  <Picker
                    value={issue.points}
                    options={pointOptions(issue)}
                    onChange={(points) => void change(issue.key, { points })}
                    variant="inline"
                    label={t('Estimate of {key}', { key: issue.key })}
                    disabled={!canChange}
                    display={issue.points !== null ? <span className="points">{issue.points}</span> : empty(t('Estimate'))}
                  />
                </td>
                <td className="refine-assignee" data-cell="assignee">
                  <UserPicker value={issue.assigneeId} onChange={(assigneeId) => void change(issue.key, { assigneeId })} variant="inline" align="end" disabled={!canChange} display={issue.assigneeId === null ? empty(t('Assignee')) : undefined} />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

/** The keys the table answers to, under the last table. */
export function RefineKeys({ hasEpics }: { hasEpics: boolean }) {
  const keys: [string, string][] = [
    ['↑ ↓', t('Choose a row')],
    ['E', t('Estimate')],
    ['A', t('Assignee')],
    ['P', t('Priority')],
    ...(hasEpics ? [['G', t('Epic')] as [string, string]] : []),
    ['1 2 3 5 8', t('Story points')],
    [t('Space'), t('Select')],
    ['Enter', t('Open')],
  ];

  return (
    <p className="refine-keys muted">
      {keys.map(([key, label]) => (
        <span key={key}>
          <kbd>{key}</kbd> {label}
        </span>
      ))}
    </p>
  );
}
