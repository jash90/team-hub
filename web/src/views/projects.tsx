import { useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { Project } from '../bindings/Project.ts';
import type { ProjectTemplateSummary } from '../bindings/ProjectTemplateSummary.ts';
import { Avatar, Button, Dialog, Field, Picker, Tag, useBusy } from '../components/ui.tsx';
import { countOf, currentLanguage, t } from '../i18n/index.ts';
import { NoProjects } from '../components/no-projects.tsx';
import { useModules } from '../modules.ts';
import { Link, navigate, setParam, useSearchParams } from '../router.tsx';
import { useRemote, useSession } from '../session.tsx';
import { newProjectBody, newProjectPath } from './new-project.ts';

function suggestKey(name: string): string {
  const words = name
    .normalize('NFD')
    .replace(/[̀-ͯ]/g, '')
    .replace(/ł/gi, 'l')
    .toUpperCase()
    .split(/[^A-Z0-9]+/)
    .filter(Boolean);

  if (words.length === 0) {
    return '';
  }

  return (words.length === 1 ? words[0].slice(0, 4) : words.map((word) => word[0]).join('')).replace(/^[0-9]+/, '').slice(0, 6);
}

export function ProjectsView() {
  const { boot, userById } = useSession();
  const params = useSearchParams();
  const creating = params.has('new');
  const showArchived = params.has('archived');
  const archived = boot.projects.filter((project) => project.archived);
  const listed = showArchived ? boot.projects : boot.projects.filter((project) => !project.archived);

  return (
    <div className="view">
      <header className="view-head">
        <div>
          <h1>{t('Projects')}</h1>
        </div>
        <div className="view-head-side">
          {archived.length > 0 && listed.length > 0 && (
            <Button variant="ghost" onClick={() => setParam('archived', showArchived ? null : '1', { replace: true })}>
              {showArchived ? t('Hide archived') : t('Show archived ({count})', { count: archived.length })}
            </Button>
          )}
          <Button variant="primary" icon="plus" onClick={() => setParam('new', '1', { replace: true })}>
            {t('New project')}
          </Button>
        </div>
      </header>

      {listed.length === 0 ? (
        <NoProjects />
      ) : (
        <div className="project-grid">
          {listed.map((project) => (
            <Link key={project.id} href={`/p/${project.key}/board`} className="project-card">
              <span className="project-card-head">
                <span className="project-badge">{project.key}</span>
                <strong>{project.name}</strong>
              </span>
              <span className="muted project-card-text">{project.description}</span>
              <span className="project-card-foot">
                <Tag>{project.boardMode === 'kanban' ? 'Kanban' : 'Scrum'}</Tag>
                {project.isPrivate && <Tag tone="amber">{t('private')}</Tag>}
                {project.archived && <Tag tone="red">{t('archived')}</Tag>}
                <span className="muted">{countOf(project.openCount, 'open issue', 'open issues')}</span>
                <span className="filter-spacer" />
                <Avatar user={userById(project.leadId)} size={22} />
              </span>
            </Link>
          ))}
        </div>
      )}

      {creating && <NewProjectDialog onClose={() => setParam('new', null, { replace: true })} />}
    </div>
  );
}

/** What a template makes, in a line under its description. */
function templateFacts(template: ProjectTemplateSummary, withPages: boolean): string {
  const facts = [
    template.boardMode === 'kanban' ? 'Kanban' : 'Scrum',
    t('issue types: {count}', { count: template.typeCount }),
    t('statuses: {count}', { count: template.statusCount }),
    t('sample issues: {count}', { count: template.sampleIssueCount }),
  ];

  if (template.sampleSprintCount > 0) {
    facts.push(t('sample sprints: {count}', { count: template.sampleSprintCount }));
  }

  if (template.sampleVersionCount > 0) {
    facts.push(t('sample versions: {count}', { count: template.sampleVersionCount }));
  }

  // The pages go into the knowledge base, so only where there is one.
  if (withPages && template.samplePageCount > 0) {
    facts.push(t('sample pages: {count}', { count: template.samplePageCount }));
  }

  return facts.join(' · ');
}

function NewProjectDialog({ onClose }: { onClose: () => void }) {
  const { refresh, boot, user } = useSession();
  const wikiOn = boot.modules.some((module) => module.id === 'wiki' && module.enabled && !module.offInOrg);
  // Other ways to start, from the modules (from Jira: for the organization's owners only).
  const sources = useModules().flatMap((module) =>
    module.newProject && (!module.newProject.adminOnly || user.orgRole === 'owner') ? [{ id: module.id, ...module.newProject }] : [],
  );
  // The module whose way was chosen; none: an empty project or a template.
  const [sourceId, setSourceId] = useState<string | null>(null);
  const source = sources.find((candidate) => candidate.id === sourceId) ?? null;
  const [form, setForm] = useState({ name: '', key: '', description: '', boardMode: 'scrum', isPrivate: false });
  // The id of the template to start from; empty: an empty project.
  const [templateId, setTemplateId] = useState('');
  const [keyTouched, setKeyTouched] = useState(false);
  const [busy, run] = useBusy();
  // Written in the language of the interface, and the samples are made in it too.
  const language = currentLanguage();
  const templates = useRemote<ProjectTemplateSummary[]>(() => api.get(`/api/project-templates?language=${language}`), [language]);
  const template = templates.data?.find((candidate) => candidate.id === templateId) ?? null;

  function submit(event: FormEvent): void {
    event.preventDefault();

    void run(async () => {
      const project = await api.post<Project>('/api/projects', newProjectBody(form, template?.id ?? null, language));
      await refresh();
      onClose();
      navigate(newProjectPath(project));
    });
  }

  const choices = (
    <div className="template-choices" role="radiogroup" aria-label={t('Start from')}>
      <strong>{t('Start from')}</strong>
      <label className="template-choice">
        <input
          type="radio"
          name="project-template"
          checked={!template && !source}
          onChange={() => {
            setTemplateId('');
            setSourceId(null);
          }}
        />
        <span>
          <strong>{t('Empty project')}</strong>
          <span className="muted">{t('The usual issue types and statuses, and no issues.')}</span>
        </span>
      </label>
      {(templates.data ?? []).map((candidate) => (
        <label key={candidate.id} className="template-choice">
          <input
            type="radio"
            name="project-template"
            checked={!source && template?.id === candidate.id}
            onChange={() => {
              setTemplateId(candidate.id);
              setSourceId(null);
            }}
          />
          <span>
            <strong>{candidate.name}</strong>
            <span className="muted">{candidate.description}</span>
            <span className="template-choice-facts">{templateFacts(candidate, wikiOn)}</span>
          </span>
        </label>
      ))}
      {sources.map((candidate) => (
        <label key={candidate.id} className="template-choice">
          <input type="radio" name="project-template" checked={source?.id === candidate.id} onChange={() => setSourceId(candidate.id)} />
          <span>
            <strong>{candidate.label()}</strong>
            <span className="muted">{candidate.description()}</span>
          </span>
        </label>
      ))}
    </div>
  );

  if (source) {
    return (
      <Dialog title={t('New project')} onClose={onClose} wide footer={<Button onClick={onClose}>{t('Cancel')}</Button>}>
        <div className="form">
          {choices}
          {source.render({ onClose })}
        </div>
      </Dialog>
    );
  }

  return (
    <Dialog
      title={t('New project')}
      onClose={onClose}
      wide
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" type="submit" form="new-project" disabled={busy || !form.name.trim() || !form.key.trim()}>
            {t('Create project')}
          </Button>
        </>
      }
    >
      <form id="new-project" className="form" onSubmit={submit}>
        {sources.length > 0 && choices}
        <Field label={t('Name')}>
          <input className="input" autoFocus required value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value, key: keyTouched ? form.key : suggestKey(event.target.value) })} />
        </Field>
        <Field label={t('Key')} hint={t('The prefix of issue keys, e.g. WEB-12. It cannot be changed later.')}>
          <input
            className="input input-mono"
            required
            maxLength={10}
            value={form.key}
            onChange={(event) => {
              setKeyTouched(true);
              setForm({ ...form, key: event.target.value.toUpperCase().replace(/[^A-Z0-9]/g, '') });
            }}
          />
        </Field>
        <Field label={t('Description')}>
          <textarea className="input" rows={2} value={form.description} onChange={(event) => setForm({ ...form, description: event.target.value })} />
        </Field>
        {sources.length === 0 && choices}
        {template ? (
          <p className="muted">{t('The sample issues have nobody assigned; change or delete them like any other issue.')} {t('Remove examples, at the top of the project or in its settings, takes every sample away at once.')}</p>
        ) : (
          <Field label={t('How the team works')}>
            <Picker
              value={form.boardMode}
              onChange={(boardMode) => setForm({ ...form, boardMode })}
              options={[
                { value: 'scrum', label: t('Scrum: sprints, a backlog to plan them from') },
                { value: 'kanban', label: t('Kanban: a continuous flow, no sprints') },
              ]}
            />
          </Field>
        )}
        <label className="check">
          <input type="checkbox" checked={form.isPrivate} onChange={(event) => setForm({ ...form, isPrivate: event.target.checked })} />
          <span>{t('Private: only members can see it')}</span>
        </label>
      </form>
    </Dialog>
  );
}
