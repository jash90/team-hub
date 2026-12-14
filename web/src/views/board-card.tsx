import type { IssueRow } from '../bindings/IssueRow.ts';
import type { Project } from '../bindings/Project.ts';
import { Icon } from '../components/icon.tsx';
import { DueDate, EpicChip, ModuleBadges, PriorityIcon, TypeIcon, VersionPicker, openIssue } from '../components/issue-bits.tsx';
import { Avatar } from '../components/ui.tsx';
import { t } from '../i18n/index.ts';
import { useSession } from '../session.tsx';

/**
 * The issue's version on its card. With `onChange` it is a picker, shown when the issue has a
 * version or there is one to give it; without, only a version the issue has is named.
 */
function CardVersion({ issue, project, onChange }: { issue: IssueRow; project: Project; onChange?: (versionId: number | null) => void }) {
  const version = project.versions.find((candidate) => candidate.id === issue.versionId);
  const name = version?.name ?? null;

  if (!onChange) {
    return name ? (
      <span className="card-version" title={`${t('Fix version')}: ${name}`}>
        <Icon name="rocket" size={12} />
        <span className="card-version-name">{name}</span>
      </span>
    ) : null;
  }

  if (!version && !project.versions.some((candidate) => !candidate.archived && !candidate.released)) {
    return null;
  }

  return (
    // A click here, or in the picker's list (a portal, whose clicks React still passes up this tree),
    // is the picker's own and must not reach the card, which would open the issue.
    <span className={name ? 'card-version-pick' : 'card-version-pick card-version-empty'} onClick={(event) => event.stopPropagation()}>
      <VersionPicker
        project={project}
        value={issue.versionId}
        onChange={onChange}
        variant="inline"
        display={
          <span className="card-version" title={name ? `${t('Fix version')}: ${name}` : t('Set the version')}>
            <Icon name="rocket" size={12} />
            {name && <span className="card-version-name">{name}</span>}
          </span>
        }
      />
    </span>
  );
}

/**
 * One issue on the board. A click anywhere on the card opens the issue; the summary is the button
 * that keyboard and screen reader users reach, and its click bubbles to the card. The card itself
 * is no button, so that the version picker can sit on it as a control of its own.
 */
export function Card({ issue, project, showEpic, onVersion }: { issue: IssueRow; project: Project; showEpic: boolean; onVersion?: (versionId: number | null) => void }) {
  const { userById } = useSession();
  const type = project.types.find((candidate) => candidate.id === issue.typeId);
  const done = project.statuses.find((status) => status.id === issue.statusId)?.category === 'done';

  return (
    <div className="card" onClick={() => openIssue(issue.key)}>
      <button type="button" className="card-open card-summary">
        {issue.summary}
      </button>
      {(showEpic && issue.parentSummary) || issue.labels.length > 0 ? (
        <span className="card-tags">
          {showEpic && issue.parentKey && issue.parentSummary && <EpicChip epicKey={issue.parentKey} summary={issue.parentSummary} nested />}
          {issue.labels.slice(0, 2).map((label) => (
            <span key={label} className="label" title={label}>
              {label}
            </span>
          ))}
        </span>
      ) : null}
      <span className="card-foot">
        <span className="card-foot-group">
          <TypeIcon type={type} />
          <span className={done ? 'issue-key issue-key-done' : 'issue-key'}>{issue.key}</span>
          <ModuleBadges issue={issue} />
          <CardVersion issue={issue} project={project} onChange={onVersion} />
        </span>
        <span className="card-foot-group card-foot-end">
          <DueDate date={issue.dueDate} done={done} short />
          {issue.subtasks.total > 0 && (
            <span className="subtasks" title={t('Subtasks')}>
              <Icon name="check" size={12} />
              {issue.subtasks.done}/{issue.subtasks.total}
            </span>
          )}
          {issue.commentCount > 0 && (
            <span className="subtasks" title={t('Comments')}>
              <Icon name="message" size={12} />
              {issue.commentCount}
            </span>
          )}
          {issue.points !== null && <span className="points">{issue.points}</span>}
          <PriorityIcon priority={issue.priority} />
          <Avatar user={userById(issue.assigneeId)} size={22} />
        </span>
      </span>
    </div>
  );
}
