// "Remove examples" on a project started from a template (TEAM-65): the notice while any example
// is left, which each person can hide in their browser, and the confirmation before
// `DELETE /api/projects/{key}/examples`, which the project's settings open too.
import { useState } from 'react';

import { api } from '../api.ts';
import type { ExamplesRemoved } from '../bindings/ExamplesRemoved.ts';
import type { Project } from '../bindings/Project.ts';
import { t } from '../i18n/index.ts';
import { useProject, useProjectReload, useStored } from '../session.tsx';
import { ExamplesBannerView, removedText } from './examples-banner.tsx';
import { ConfirmDialog, toast } from './ui.tsx';

/** Mount it with the project's id as its key: what was hidden is remembered per project. */
export function ProjectExamples() {
  const project = useProject();
  const [hidden, setHidden] = useStored<boolean>(`examples-hidden:${project.id}`, false);
  const [confirming, setConfirming] = useState(false);

  if (hidden || project.exampleCount <= 0) {
    return null;
  }

  return (
    <>
      <ExamplesBannerView count={project.exampleCount} canRemove={project.role === 'admin'} onRemove={() => setConfirming(true)} onHide={() => setHidden(true)} />
      {confirming && <RemoveExamplesDialog project={project} onClose={() => setConfirming(false)} />}
    </>
  );
}

export function RemoveExamplesDialog({ project, onClose }: { project: Project; onClose: () => void }) {
  const reload = useProjectReload();

  return (
    <ConfirmDialog
      title={t('Remove the examples?')}
      body={t(
        'The sample issues, pages, sprints and releases the template made go for good, with any changes made to them and the comments, logged time, attachments and links on them. The issue types, statuses and the issues and pages people made stay; an example somebody built on is kept as theirs.',
      )}
      confirm={t('Remove examples')}
      danger
      onClose={onClose}
      onConfirm={async () => {
        const removed = await api.del<ExamplesRemoved>(`/api/projects/${encodeURIComponent(project.key)}/examples`);
        toast(removedText(removed));
        await reload();
      }}
    />
  );
}
