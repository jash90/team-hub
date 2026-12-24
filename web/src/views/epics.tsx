import { useState } from 'react';

import type { IssueRow } from '../bindings/IssueRow.ts';
import { EpicFacts, useEpicIssues } from '../components/epic-facts.tsx';
import { Icon } from '../components/icon.tsx';
import { DueDate, IssueKey, IssueLine, StatusPill, TypeIcon, canEdit } from '../components/issue-bits.tsx';
import { Avatar, Button, Empty, ErrorNote, ProgressBar, SkeletonRows } from '../components/ui.tsx';
import { epicTypesKey, loadEpics } from '../epics.ts';
import { countOf, t } from '../i18n/index.ts';
import { ISSUES_PACE, changesIssues, useProject, useRemote, useSession, useStored, type LiveEvent } from '../session.tsx';
import { CreateIssueDialog } from './lazy.ts';

/**
 * The project's epics, each with how many of its issues are done; a row opens to list them.
 * Progress counts issues, not points: the epic's row already carries the tally of its children.
 */
export function EpicsView() {
  const project = useProject();
  const { userById } = useSession();
  const editable = canEdit(project);
  const [showDone, setShowDone] = useStored(`epics-done:${project.key}`, true);
  const [expanded, setExpanded] = useState<string[]>([]);
  const [creating, setCreating] = useState(false);
  const live = (event: LiveEvent) => event.projectId === project.id && changesIssues(event);
  const epics = useRemote(() => loadEpics(project), [project.key, epicTypesKey(project)], live, ISSUES_PACE);
  const epicType = project.types.find((type) => type.level === 'epic');
  const isDone = (epic: IssueRow) => project.statuses.find((status) => status.id === epic.statusId)?.category === 'done';
  const shown = (epics.data ?? []).filter((epic) => showDone || !isDone(epic));

  function toggle(key: string): void {
    setExpanded((open) => (open.includes(key) ? open.filter((other) => other !== key) : [...open, key]));
  }

  return (
    <div className="view">
      <header className="view-head">
        <div>
          <h1>{t('Epics')}</h1>
          <p className="muted">{t('Each epic with the issues in it and how many of them are done.')}</p>
        </div>
        <div className="view-head-side">
          <label className="check">
            <input type="checkbox" checked={showDone} onChange={(event) => setShowDone(event.target.checked)} />
            <span>{t('Show done')}</span>
          </label>
          {editable && epicType && (
            <Button variant="primary" icon="plus" onClick={() => setCreating(true)}>
              {t('Create an epic')}
            </Button>
          )}
        </div>
      </header>

      {epics.error && <ErrorNote message={epics.error} />}
      {!epics.data && !epics.error && (
        <section className="panel">
          <SkeletonRows rows={4} />
        </section>
      )}

      {epics.data && shown.length === 0 && (
        <section className="panel">
          <Empty icon="flag" title={epics.data.length === 0 ? t('No epics yet') : t('Every epic is done')}>
            {epics.data.length === 0 ? t('An epic is a larger piece of work that groups issues. Here you see what is in each one and how far along it is.') : t('Tick "Show done" to see them.')}
          </Empty>
        </section>
      )}

      {shown.map((epic) => {
        const open = expanded.includes(epic.key);
        const status = project.statuses.find((candidate) => candidate.id === epic.statusId);
        const type = project.types.find((candidate) => candidate.id === epic.typeId);
        const { done, total } = epic.subtasks;

        return (
          <section key={epic.id} className="panel epic-row" aria-label={`${epic.key} ${epic.summary}`}>
            <header className="release-head">
              {/* The arrow and the summary (which takes the free width) both open the row; the summary is the one control for keyboards. */}
              <button type="button" className="fold epic-row-arrow" tabIndex={-1} aria-hidden="true" onClick={() => toggle(epic.key)}>
                <Icon name={open ? 'chevronDown' : 'chevronRight'} />
              </button>
              <TypeIcon type={type} />
              <IssueKey issue={epic} done={status?.category === 'done'} />
              <button type="button" className="fold epic-row-summary" aria-expanded={open} title={epic.summary} onClick={() => toggle(epic.key)}>
                <strong>{epic.summary}</strong>
              </button>
              {status && <StatusPill status={status} />}
              <DueDate date={epic.dueDate} done={status?.category === 'done'} short />
              <Avatar user={userById(epic.assigneeId)} size={22} />
              <span className="release-progress" title={t('{done} of {issues} done', { done, issues: countOf(total, 'issue', 'issues') })}>
                <ProgressBar done={done} total={total} />
                <span className="muted">
                  {done}/{total}
                </span>
              </span>
            </header>
            {open && <EpicIssues epic={epic} />}
          </section>
        );
      })}

      {epics.data && shown.length > 0 && <p className="muted epic-count">{countOf(shown.length, 'epic', 'epics')}</p>}

      {creating && epicType && <CreateIssueDialog projectKey={project.key} defaults={{ typeId: epicType.id }} onClose={() => setCreating(false)} />}
    </div>
  );
}

function EpicIssues({ epic }: { epic: IssueRow }) {
  const project = useProject();
  const issues = useEpicIssues(project, epic.key);

  if (issues.error) {
    return <ErrorNote message={issues.error} />;
  }

  if (!issues.data) {
    return <SkeletonRows rows={3} />;
  }

  return (
    <>
      <EpicFacts project={project} epicKey={epic.key} data={issues.data} layout="strip" />
      <div className="release-issues">
        {issues.data.issues.length === 0 ? <p className="muted panel-empty">{t('No issues in this epic yet.')}</p> : issues.data.issues.map((issue) => <IssueLine key={issue.id} issue={issue} project={project} compact />)}
      </div>
    </>
  );
}
