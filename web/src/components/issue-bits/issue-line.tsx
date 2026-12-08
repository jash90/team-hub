import type { ReactNode } from 'react';

import type { IssueRow } from '../../bindings/IssueRow.ts';
import type { Project } from '../../bindings/Project.ts';
import { useSession } from '../../session.tsx';
import { Avatar } from '../ui/avatar.tsx';
import { DueDate } from './due-date.tsx';
import { EpicChip } from './epic-chip.tsx';
import { IssueKey } from './issue-key.tsx';
import { ModuleBadges } from './module-badges.tsx';
import { PriorityIcon } from './priority.tsx';
import { StatusPill } from './status-pill.tsx';
import { TypeIcon } from './type-icon.tsx';

type LineProps = {
  issue: IssueRow;
  project?: Project;
  /** Extra content at the end of the line. */
  trailing?: ReactNode;
  /** Leaves out labels and the epic, where the line has little room. */
  compact?: boolean;
  /** Leaves out the epic only, where the page already says which epic is shown. */
  hideEpic?: boolean;
};

/** One issue on one line: lists on the dashboard, in the backlog, under an epic. */
export function IssueLine({ issue, project, trailing, compact, hideEpic }: LineProps) {
  const { userById } = useSession();
  const status = project?.statuses.find((candidate) => candidate.id === issue.statusId);
  const type = project?.types.find((candidate) => candidate.id === issue.typeId);

  return (
    <div className="issue-line">
      {project && <TypeIcon type={type} />}
      <IssueKey issue={issue} done={status?.category === 'done'} />
      <span className="issue-line-summary" title={issue.summary}>
        {issue.summary}
      </span>
      <span className="issue-line-meta">
        {!compact && !hideEpic && issue.parentKey && type?.level === 'standard' && <EpicChip epicKey={issue.parentKey} summary={issue.parentSummary} />}
        {!compact &&
          issue.labels.slice(0, 3).map((label) => (
            <span key={label} className="label">
              {label}
            </span>
          ))}
        <ModuleBadges issue={issue} />
        <DueDate date={issue.dueDate} done={status?.category === 'done'} short />
        {status && <StatusPill status={status} />}
        {issue.points !== null && <span className="points">{issue.points}</span>}
        <PriorityIcon priority={issue.priority} />
        <Avatar user={userById(issue.assigneeId)} size={22} />
        {trailing}
      </span>
    </div>
  );
}
