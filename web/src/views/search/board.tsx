import { api } from '../../api.ts';
import type { IssueRow } from '../../bindings/IssueRow.ts';
import type { Project } from '../../bindings/Project.ts';
import { IssueKey, StatusPicker, StatusPill, canEdit, categoryLabel } from '../../components/issue-bits.tsx';
import { useBusy } from '../../components/ui.tsx';
import { t } from '../../i18n/index.ts';
import { Card } from '../board-card.tsx';
import { groupResults, transitionTargets } from './columns.ts';

type Props = { issues: IssueRow[]; projects: Map<number, Project>; reload: () => Promise<unknown> };

function ResultCard({ issue, project, reload }: { issue: IssueRow; project: Project; reload: Props['reload'] }) {
  const [busy, run] = useBusy();
  const editable = canEdit(project) && !project.archived;
  const status = project.statuses.find((item) => item.id === issue.statusId);
  const update = (patch: { versionId: number | null } | { statusId: number }) => {
    if (!editable || busy) return;
    void run(async () => {
      await api.patch('/api/issues/' + issue.key, patch);
      await reload();
    });
  };
  return (
    <article aria-label={issue.key}>
      <Card issue={issue} project={project} showEpic onVersion={editable ? (versionId) => update({ versionId }) : undefined} />
      {editable ? (
        <StatusPicker project={project} value={issue.statusId} allowed={transitionTargets(project, issue.statusId)}
          disabled={busy} onChange={(statusId) => update({ statusId })} />
      ) : status && <StatusPill status={status} />}
    </article>
  );
}

export function ResultsBoard({ issues, projects, reload }: Props) {
  const columns = groupResults(issues, projects);
  return (
    <div className="filter-board">
      {(['todo', 'in_progress', 'done', 'unknown'] as const).map((key) => {
        if (key === 'unknown' && !columns.unknown.length) return null;
        return (
          <section key={key}>
            <h3>{key === 'unknown' ? t('Unmapped status') : categoryLabel(key)} · {columns[key].length}</h3>
            {columns[key].map((issue) => key === 'unknown'
              ? <p key={issue.id}><IssueKey issue={issue} /> {issue.summary}</p>
              : <ResultCard key={issue.id} issue={issue} project={projects.get(issue.projectId)!} reload={reload} />)}
          </section>
        );
      })}
    </div>
  );
}
