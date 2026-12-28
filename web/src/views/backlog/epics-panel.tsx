// The backlog's Epics panel: the project's open epics with their progress. Choosing one
// narrows the backlog to its issues; dropping an issue on one puts the issue in that epic.

import { useEffect, useState } from 'react';

import type { IssueRow } from '../../bindings/IssueRow.ts';
import type { Project } from '../../bindings/Project.ts';
import type { useIssueDrag } from '../../components/dnd.ts';
import { EpicFacts, useEpicIssues } from '../../components/epic-facts.tsx';
import { Icon } from '../../components/icon.tsx';
import { openIssue } from '../../components/issue-bits.tsx';
import { Button, ErrorNote, ProgressBar, SkeletonCard, SkeletonGroup, SkeletonText } from '../../components/ui.tsx';
import { epicTypesKey, loadEpics } from '../../epics.ts';
import { t } from '../../i18n/index.ts';
import { Link } from '../../router.tsx';
import { ISSUES_PACE, changesIssues, useRemote } from '../../session.tsx';
import { CreateIssueDialog } from '../lazy.ts';

/** The choice that keeps the issues without an epic; `null` keeps every issue. */
export const NO_EPIC = '';

/** The drop zones of the panel are named `epic:<key>`, and `epic:` for "no epic". */
export const EPIC_ZONE = 'epic:';

type Drag = ReturnType<typeof useIssueDrag>;

type PanelProps = {
  project: Project;
  editable: boolean;
  /** An epic's key, NO_EPIC, or null for every issue. */
  choice: string | null;
  /** The choice, with the epic's summary when it is an epic. */
  onChoose: (choice: string | null, summary?: string) => void;
  drag: Drag;
  onHide: () => void;
};

export function EpicsPanel({ project, editable, choice, onChoose, drag, onHide }: PanelProps) {
  const epics = useRemote(() => loadEpics(project, { open: true }), [project.key, epicTypesKey(project)], (event) => event.projectId === project.id && changesIssues(event), ISSUES_PACE);
  const [creating, setCreating] = useState(false);
  const epicType = project.types.find((type) => type.level === 'epic');
  const dropProps = (zone: string) => (editable ? drag.zone(zone) : {});
  const isTarget = (zone: string) => drag.spot?.zone === zone;
  const target = (zone: string) => (isTarget(zone) ? ' epics-panel-drop' : '');

  // An epic that was finished or deleted meanwhile is no longer a choice.
  useEffect(() => {
    if (epics.data && choice && !epics.data.some((epic) => epic.key === choice)) {
      onChoose(null);
    }
  }, [epics.data, choice, onChoose]);

  return (
    <aside className={drag.dragging && editable ? 'epics-panel epics-panel-dragging' : 'epics-panel'} aria-label={t('Epics')}>
      <div className="epics-panel-head">
        <strong>{t('Epics')}</strong>
        <Button variant="ghost" size="sm" icon="x" aria-label={t('Hide epics')} onClick={onHide} />
      </div>
      <button type="button" className={choice === null ? 'epics-panel-choice is-on' : 'epics-panel-choice'} aria-pressed={choice === null} onClick={() => onChoose(null)}>
        {t('All issues')}
      </button>
      {epics.error && <ErrorNote message={epics.error} />}
      {!epics.data && !epics.error && (
        <SkeletonGroup className="skeleton-text">
          {[0, 1, 2, 3].map((index) => (
            <SkeletonCard key={index} lines={1} />
          ))}
        </SkeletonGroup>
      )}
      {epics.data?.map((epic) => (
        <div key={epic.id} className={`epics-panel-epic${choice === epic.key ? ' is-on' : ''}${target(EPIC_ZONE + epic.key)}`} {...dropProps(EPIC_ZONE + epic.key)}>
          <PanelEpic project={project} epic={epic} chosen={choice === epic.key} onChoose={() => (choice === epic.key ? onChoose(null) : onChoose(epic.key, epic.summary))} />
          {isTarget(EPIC_ZONE + epic.key) && <p className="epics-panel-drop-label">{t('Drop to put it in this epic')}</p>}
        </div>
      ))}
      {epics.data?.length === 0 && <p className="muted epics-panel-empty">{t('No open epics.')}</p>}
      <div className={`epics-panel-zone${target(EPIC_ZONE)}`} {...dropProps(EPIC_ZONE)}>
        <button type="button" className={choice === NO_EPIC ? 'epics-panel-choice is-on' : 'epics-panel-choice'} aria-pressed={choice === NO_EPIC} onClick={() => onChoose(choice === NO_EPIC ? null : NO_EPIC)}>
          {t('Issues without epic')}
        </button>
        {isTarget(EPIC_ZONE) && <p className="epics-panel-drop-label">{t('Drop to take it out of its epic')}</p>}
      </div>
      {editable && epicType && (
        <Button size="sm" icon="plus" onClick={() => setCreating(true)}>
          {t('Create an epic')}
        </Button>
      )}
      {editable && epics.data && epics.data.length > 0 && <p className="muted epics-panel-hint">{t('Drag an issue onto an epic to put it there, or tick issues and use "Change selected".')}</p>}
      {creating && epicType && <CreateIssueDialog projectKey={project.key} defaults={{ typeId: epicType.id }} onClose={() => setCreating(false)} />}
    </aside>
  );
}

function PanelEpic({ project, epic, chosen, onChoose }: { project: Project; epic: IssueRow; chosen: boolean; onChoose: () => void }) {
  const [open, setOpen] = useState(false);
  const { done, total } = epic.subtasks;

  return (
    <>
      <div className="epics-panel-epic-head">
        {/* The whole card chooses the epic; only the arrow beside it opens the details. */}
        <button type="button" className="epics-panel-pick" aria-pressed={chosen} title={epic.summary} onClick={onChoose}>
          <strong>{epic.summary}</strong>
          <span className="epics-panel-progress">
            <span className="epics-panel-key">{epic.key}</span>
            <span className="epics-panel-bar" aria-hidden="true">
              <ProgressBar done={done} total={total} />
            </span>
            <span className="muted">
              {done}/{total}
            </span>
          </span>
        </button>
        <button type="button" className="epics-panel-more" aria-expanded={open} aria-label={t('Details of {key}', { key: epic.key })} title={t('Details of {key}', { key: epic.key })} onClick={() => setOpen(!open)}>
          <Icon name={open ? 'chevronUp' : 'chevronDown'} />
        </button>
      </div>
      {open && (
        <div className="epics-panel-details">
          <PanelFacts project={project} epicKey={epic.key} />
          <Link
            href={`/issue/${epic.key}`}
            onClick={(event) => {
              if (event.button === 0 && !event.metaKey && !event.ctrlKey) {
                event.preventDefault();
                openIssue(epic.key);
              }
            }}
          >
            {t('Open {key}', { key: epic.key })}
          </Link>
        </div>
      )}
    </>
  );
}

function PanelFacts({ project, epicKey }: { project: Project; epicKey: string }) {
  const issues = useEpicIssues(project, epicKey);

  if (issues.error) {
    return <ErrorNote message={issues.error} />;
  }

  return issues.data ? <EpicFacts project={project} epicKey={epicKey} data={issues.data} layout="list" /> : <SkeletonText lines={3} />;
}
