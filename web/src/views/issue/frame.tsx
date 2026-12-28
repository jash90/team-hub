import { useRef, useState } from 'react';

import { api } from '../../api.ts';
import type { Issue } from '../../bindings/Issue.ts';
import type { Project } from '../../bindings/Project.ts';
import { GoneNotice } from '../../components/gone-notice.tsx';
import { Icon } from '../../components/icon.tsx';
import { IssueKey, IssueLine, TypeIcon, canEdit } from '../../components/issue-bits.tsx';
import { Markdown, MarkdownEditor } from '../../components/markdown.tsx';
import { AskButton, Button, ConfirmDialog, Empty, ErrorNote, InlineEdit, Menu, ProgressBar, StandingToast, attempt, copyText } from '../../components/ui.tsx';
import { keepDraft, useDraft } from '../../drafts.ts';
import { useHeld } from '../../held.ts';
import { t } from '../../i18n/index.ts';
import { withOrg } from '../../links.ts';
import { useModules } from '../../modules.ts';
import { Link, navigate, setParam } from '../../router.tsx';
import { useProjectData, useRemote, useSession, type Remote } from '../../session.tsx';
import { CreateIssueDialog } from '../lazy.ts';
import { Activity } from './activity.tsx';
import { AttachmentGrid } from './attachments.tsx';
import { touchesIssue } from './changes.ts';
import { LinkDialog, WorkDialog } from './dialogs.tsx';
import type { Patch } from './patch.ts';
import { IssueSide } from './side.tsx';
import { IssuePlaceholder } from '../placeholders.tsx';

export function IssueView({ issueKey, mode }: { issueKey: string; mode: 'page' | 'drawer' }) {
  const projectKey = issueKey.split('-')[0];
  const project = useProjectData(projectKey);
  const issue: Remote<Issue> = useRemote(
    () => api.get<Issue>(`/api/issues/${issueKey}`),
    [issueKey],
    (event) => issue.data !== undefined && touchesIssue(event, issue.data),
  );

  if ((issue.error && !issue.data) || (project.error && !project.data)) {
    return (
      <div className="issue-frame">
        <ErrorNote message={issue.error ?? project.error ?? ''} />
        {mode === 'drawer' && <Button onClick={() => setParam('issue', null)}>{t('Close')}</Button>}
      </div>
    );
  }

  if (!issue.data || !project.data) {
    return <IssuePlaceholder />;
  }

  return (
    <>
      <GoneNotice name={issueKey} error={issue.error} />
      <IssueBody issue={issue.data} project={project.data} mode={mode} reload={issue.reload} />
    </>
  );
}

function IssueBody({ issue, project, mode, reload }: { issue: Issue; project: Project; mode: 'page' | 'drawer'; reload: () => Promise<void> }) {
  const { boot, user, userById } = useSession();
  const modules = useModules(project.key);
  const editable = canEdit(project);
  const type = project.types.find((candidate) => candidate.id === issue.typeId);
  const watching = issue.watchers.includes(user.id);
  const [dialog, setDialog] = useState<'link' | 'work' | 'delete' | 'child' | null>(null);
  const [draft, setDraft] = useDraft<{ text: string; from: string }>(`description:${issue.id}`);
  // As with a comment, an editor with a text left here earlier takes no focus.
  const [editor, setEditor] = useState<'kept' | 'opened' | null>(draft === null ? null : 'kept');
  // What somebody reads stays as it is when it changes elsewhere, until they ask for the new version.
  const held = useHeld(issue.id, issue.description, (text) => text, editor !== null, draft?.from);
  const description = draft?.text ?? held.shown;
  const fileInput = useRef<HTMLInputElement>(null);

  /** Whether the server took it. */
  async function update(patch: Patch): Promise<boolean> {
    const saved = await attempt(() => api.patch(`/api/issues/${issue.key}`, patch));
    void reload();

    return saved !== undefined;
  }

  function closeEditor(): void {
    setDraft(null);
    setEditor(null);
  }

  /** A description the server refuses stays in the editor, for another try. */
  async function saveDescription(): Promise<void> {
    held.writing(description);

    if (await update({ description })) {
      closeEditor();
    }
  }

  async function upload(files: FileList | null): Promise<void> {
    for (const file of Array.from(files ?? [])) {
      await attempt(() => api.upload(`/api/issues/${issue.key}/attachments`, file));
    }

    void reload();
  }

  const childLevel = type?.level === 'epic' ? 'standard' : 'subtask';
  const childType = project.types.find((candidate) => candidate.level === childLevel && (childLevel === 'subtask' || candidate.name === 'Story')) ?? project.types.find((candidate) => candidate.level === childLevel);

  return (
    <div className={`issue-frame issue-${mode}`}>
      <header className="issue-head">
        <div className="crumbs">
          <Link href={`/p/${project.key}/board`}>{project.name}</Link>
          {issue.parentKey && (
            <>
              <Icon name="chevronRight" size={12} />
              <IssueKey issue={{ key: issue.parentKey }} />
            </>
          )}
          <Icon name="chevronRight" size={12} />
          <span className="crumb-current">
            <TypeIcon type={type} />
            {issue.key}
          </span>
        </div>
        <div className="issue-head-actions">
          <Button variant="ghost" size="sm" icon="eye" className={watching ? 'is-on' : ''} onClick={() => void attempt(() => api.put(`/api/issues/${issue.key}/watch`, { watching: !watching })).then(reload)} title={t('People watching get notified about changes')}>
            {watching ? t('Watching') : t('Watch')} · {issue.watchers.length}
          </Button>
          <Button variant="ghost" size="sm" icon="link" onClick={() => void copyText(`${window.location.origin}${withOrg(`/issue/${issue.key}`, boot.org?.id ?? null)}`)} aria-label={t('Copy link')} title={t('Copy link')} />
          <Menu
            label={t('More')}
            items={[
              ...(mode === 'drawer' ? [{ label: t('Open full page'), icon: 'external' as const, onSelect: () => navigate(`/issue/${issue.key}`) }] : []),
              { label: t('Link issue'), icon: 'link', onSelect: () => setDialog('link'), disabled: !editable },
              { label: t('Log work'), icon: 'clock', onSelect: () => setDialog('work'), disabled: !editable },
              { label: t('Attach file'), icon: 'paperclip', onSelect: () => fileInput.current?.click(), disabled: !editable },
              { label: t('Delete issue'), icon: 'trash', danger: true, onSelect: () => setDialog('delete'), disabled: !editable },
            ]}
          />
          {mode === 'drawer' && <Button variant="ghost" icon="x" onClick={() => setParam('issue', null)} aria-label={t('Close')} />}
        </div>
      </header>

      <div className="issue-columns">
        <div className="issue-main">
          {editable ? <InlineEdit className="issue-title" value={issue.summary} onSave={(summary) => void update({ summary })} multiline /> : <h1 className="issue-title">{issue.summary}</h1>}

          <section className="issue-section">
            <div className="section-head">
              <h3>{t('Description')}</h3>
              {editable && !editor && (
                <Button
                  size="sm"
                  variant="ghost"
                  icon="edit"
                  onClick={() => {
                    held.show();
                    setEditor('opened');
                  }}
                >
                  {t('Edit')}
                </Button>
              )}
            </div>
            {editor ? (
              <>
                <MarkdownEditor
                  value={description}
                  onChange={(text) => setDraft(text === held.shown ? null : { text, from: held.shown })}
                  rows={10}
                  autoFocus={editor === 'opened'}
                  onSubmit={() => void saveDescription()}
                />
                <div className="row-end">
                  <Button
                    onClick={() => {
                      held.show();
                      closeEditor();
                    }}
                  >
                    {t('Cancel')}
                  </Button>
                  <Button variant="primary" onClick={() => void saveDescription()}>
                    {t('Save')}
                  </Button>
                </div>
              </>
            ) : held.shown.trim() ? (
              <Markdown text={held.shown} />
            ) : (
              <p className="muted">{t('No description yet.')}</p>
            )}
            {held.newer && (
              <StandingToast
                text={editor ? t('{key}: the description was changed elsewhere while you are editing it.', { key: issue.key }) : t('{key}: the description has a newer version.', { key: issue.key })}
                action={editor ? undefined : { label: t('Show'), run: held.show }}
                onClose={held.close}
              />
            )}
          </section>

          {(type?.level !== 'subtask' || issue.children.length > 0) && (
            <section className="issue-section">
              <div className="section-head">
                <h3>{type?.level === 'epic' ? t('Issues in this epic') : t('Subtasks')}</h3>
                {issue.children.length > 0 && (
                  <span className="section-progress">
                    <ProgressBar done={issue.subtasks.done} total={issue.subtasks.total} />
                    <span className="muted">
                      {issue.subtasks.done}/{issue.subtasks.total}
                    </span>
                  </span>
                )}
                {editable && childType && (
                  <Button size="sm" variant="ghost" icon="plus" onClick={() => setDialog('child')}>
                    {t('Add')}
                  </Button>
                )}
              </div>
              {issue.children.map((child) => (
                <IssueLine key={child.id} issue={child} project={project} compact />
              ))}
              {issue.children.length === 0 && <p className="muted">{type?.level === 'epic' ? t('No issues in this epic yet.') : t('No subtasks.')}</p>}
            </section>
          )}

          {issue.links.length > 0 && (
            <section className="issue-section">
              <div className="section-head">
                <h3>{t('Linked issues')}</h3>
              </div>
              {issue.links.map((link) => (
                <IssueLine
                  key={link.id}
                  compact
                  issue={link.issue}
                  project={link.issue.projectId === project.id ? project : undefined}
                  trailing={
                    <>
                      <span className="link-kind">{linkLabel(link.type, link.direction)}</span>
                      {editable && (
                        <AskButton
                          size="sm"
                          variant="ghost"
                          icon="x"
                          aria-label={t('Remove link')}
                          question={{ title: t('Remove the link to {key}?', { key: link.issue.key }), body: t('Both issues stay, only the link between them goes.'), confirm: t('Remove') }}
                          onConfirm={async () => {
                            await api.del(`/api/links/${link.id}`);
                            void reload();
                          }}
                        />
                      )}
                    </>
                  }
                />
              ))}
            </section>
          )}

          {issue.attachments.length > 0 && (
            <section className="issue-section">
              <div className="section-head">
                <h3>{t('Attachments')}</h3>
              </div>
              <AttachmentGrid
                attachments={issue.attachments}
                uploaderName={(id) => userById(id)?.name ?? ''}
                onDelete={
                  editable
                    ? async (attachment) => {
                        await api.del(`/api/attachments/${attachment.id}`);
                        void reload();
                      }
                    : undefined
                }
              />
            </section>
          )}

          <div className="issue-panels">
            {modules.map((module) => {
              const Panel = module.issuePanel;

              return Panel && issue.panels[module.id] !== undefined ? <Panel key={module.id} issue={issue} reload={() => void reload()} reloadText={() => void reload().then(held.show)} /> : null;
            })}
          </div>

          <Activity issue={issue} editable={editable} reload={reload} />
        </div>

        <IssueSide issue={issue} project={project} editable={editable} update={update} onLogWork={() => setDialog('work')} />
      </div>

      <input ref={fileInput} type="file" multiple hidden onChange={(event) => void upload(event.target.files).then(() => (event.target.value = ''))} />
      {dialog === 'link' && <LinkDialog issue={issue} onClose={() => setDialog(null)} onDone={reload} />}
      {dialog === 'work' && <WorkDialog issue={issue} onClose={() => setDialog(null)} onDone={reload} />}
      {dialog === 'child' && childType && (
        <CreateIssueDialog projectKey={project.key} defaults={{ parentKey: issue.key, typeId: childType.id, sprintId: childLevel === 'subtask' ? issue.sprintId : null }} onClose={() => setDialog(null)} />
      )}
      {dialog === 'delete' && (
        <ConfirmDialog
          title={t('Delete {key}?', { key: issue.key })}
          body={t('The issue, its comments, history and attachments are removed for good. Subtasks stay, without a parent.')}
          confirm={t('Delete issue')}
          danger
          onClose={() => setDialog(null)}
          onConfirm={async () => {
            await api.del(`/api/issues/${issue.key}`);
            // What was being written about it has nowhere to go any more.
            keepDraft(`description:${issue.id}`, null);
            keepDraft(`comment-new:${issue.id}`, null);
            issue.comments.forEach((comment) => keepDraft(`comment:${comment.id}`, null));

            if (mode === 'drawer') {
              setParam('issue', null);
            } else {
              navigate(`/p/${project.key}/board`);
            }
          }}
        />
      )}
    </div>
  );
}

function linkLabel(type: string, direction: string): string {
  if (type === 'blocks') {
    return direction === 'outward' ? t('blocks') : t('is blocked by');
  }

  if (type === 'duplicates') {
    return direction === 'outward' ? t('duplicates') : t('is duplicated by');
  }

  return t('relates to');
}

export function IssueListEmpty({ title }: { title: string }) {
  return <Empty icon="check" title={title} />;
}
