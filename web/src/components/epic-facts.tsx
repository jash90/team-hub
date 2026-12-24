// What is in an epic, in numbers: the issues under it, how many are done, which have no
// estimate, and the points. Shown on the Epics page and in the backlog's Epics panel.

import { api } from '../api.ts';
import type { IssueRow } from '../bindings/IssueRow.ts';
import type { Project } from '../bindings/Project.ts';
import { countOf, t } from '../i18n/index.ts';
import { Link } from '../router.tsx';
import { ISSUES_PACE, changesIssues, useRemote, type Remote } from '../session.tsx';

/** As many issues as one search answers with; an epic with more is counted from these only. */
const LIMIT = 500;

export type EpicIssues = { issues: IssueRow[]; total: number };

/** The issues in an epic, in status then rank order, kept up to date. */
export function useEpicIssues(project: Project, epicKey: string): Remote<EpicIssues> {
  return useRemote(
    () => api.get<EpicIssues>(`/api/search?limit=${LIMIT}&q=${encodeURIComponent(`parent = ${epicKey} ORDER BY status, rank`)}`),
    [epicKey],
    (event) => event.projectId === project.id && changesIssues(event),
    ISSUES_PACE,
  );
}

/** The project's issue search, showing every issue in the epic. */
export function epicIssuesHref(project: Project, epicKey: string): string {
  return `/p/${project.key}/issues?q=${encodeURIComponent(`parent = ${epicKey} ORDER BY rank`)}`;
}

function tally(project: Project, issues: IssueRow[]) {
  const done = (issue: IssueRow) => project.statuses.find((status) => status.id === issue.statusId)?.category === 'done';
  const points = (list: IssueRow[]) => list.reduce((sum, issue) => sum + (issue.points ?? 0), 0);

  return {
    done: issues.filter(done).length,
    unestimated: issues.filter((issue) => issue.points === null).length,
    points: points(issues),
    pointsDone: points(issues.filter(done)),
  };
}

/** Points as people write them: 3, 2.5. */
function formatPoints(value: number): number {
  return Math.round(value * 10) / 10;
}

/**
 * The numbers of one epic. `list` lays them out as label and value (the backlog's panel),
 * `strip` in one line over the epic's issues (the Epics page).
 */
export function EpicFacts({ project, epicKey, data, layout }: { project: Project; epicKey: string; data: EpicIssues; layout: 'list' | 'strip' }) {
  const { done, unestimated, points, pointsDone } = tally(project, data.issues);
  const partial = data.total > data.issues.length;
  const href = epicIssuesHref(project, epicKey);
  const note = partial && <p className="muted epic-facts-note">{t('Counted from the first {count} issues.', { count: data.issues.length })}</p>;

  if (layout === 'strip') {
    return (
      <div className="epic-strip">
        <span>{countOf(data.total, 'issue', 'issues')}</span>
        <span>{t('Completed: {count}', { count: done })}</span>
        <span>{t('Unestimated: {count}', { count: unestimated })}</span>
        <span>{t('Estimate: {done} of {points}', { done: formatPoints(pointsDone), points: countOf(formatPoints(points), 'pt', 'pts') })}</span>
        {note}
        <span className="filter-spacer" />
        <Link href={href}>{t('All issues in the search')}</Link>
      </div>
    );
  }

  return (
    <div>
      <dl className="epic-facts">
        <dt>{t('Issues')}</dt>
        <dd>{data.total}</dd>
        <dt>{t('Completed')}</dt>
        <dd>{done}</dd>
        <dt>{t('Unestimated')}</dt>
        <dd>{unestimated}</dd>
        <dt>{t('Estimate')}</dt>
        <dd>{countOf(formatPoints(points), 'pt', 'pts')}</dd>
      </dl>
      {note}
      <div className="epic-facts-links">
        <Link href={href}>{t('All issues in the search')}</Link>
      </div>
    </div>
  );
}
