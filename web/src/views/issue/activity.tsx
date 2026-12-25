import { useState, type ReactNode } from 'react';

import { api } from '../../api.ts';
import type { Change } from '../../bindings/Change.ts';
import type { Comment } from '../../bindings/Comment.ts';
import type { Issue } from '../../bindings/Issue.ts';
import { Markdown, MarkdownEditor } from '../../components/markdown.tsx';
import { AskButton, Avatar, Button, Tabs, attempt, nameShown, personName, useBusy } from '../../components/ui.tsx';
import { useDraft } from '../../drafts.ts';
import { formatDate, formatDateTime, formatMinutes, t, timeAgo } from '../../i18n/index.ts';
import { useSession, useStored } from '../../session.tsx';

const FIELD_NAMES: Record<string, string> = {
  status: 'status',
  assignee: 'assignee',
  reporter: 'reporter',
  summary: 'summary',
  description: 'description',
  priority: 'priority',
  type: 'type',
  sprint: 'sprint',
  version: 'fix version',
  points: 'story points',
  due: 'due date',
  estimate: 'estimate',
  labels: 'labels',
  components: 'components',
  parent: 'parent',
  link: 'link',
  attachment: 'attachment',
};

/** What a change was made to. A module's own value (`ext:<name>`) goes by the name people gave it, which is not ours to translate. */
export function changedField(field: string): string {
  return field.startsWith('ext:') ? field.slice('ext:'.length) : t(FIELD_NAMES[field] ?? field);
}

export function Activity({ issue, editable, reload }: { issue: Issue; editable: boolean; reload: () => void }) {
  const { user, userById } = useSession();
  const [tab, setTab] = useStored('issue-activity', 'comments');
  const [kept, setKept] = useDraft<string>(`comment-new:${issue.id}`);
  const draft = kept ?? '';
  const [busy, run] = useBusy();

  function send(): void {
    if (!draft.trim()) {
      return;
    }

    void run(async () => {
      await api.post(`/api/issues/${issue.key}/comments`, { body: draft });
      setKept(null);
      reload();
    });
  }

  const author = (comment: Comment | Change, id: number | null, label: string | null) => {
    const person = userById(id);

    return (
      <>
        <Avatar user={person} size={26} label={(person && personName(person)) ?? label ?? undefined} />
        <strong>{(person && personName(person)) ?? label ?? t('Someone')}</strong>
        {person && label && <span className="tag tag-neutral">{label}</span>}
        <span className="muted" title={formatDateTime(comment.createdAt)}>
          {timeAgo(comment.createdAt)}
        </span>
      </>
    );
  };

  return (
    <section className="issue-section">
      <div className="section-head">
        <h3>{t('Activity')}</h3>
      </div>
      <Tabs
        tabs={[
          { id: 'comments', label: t('Comments'), count: issue.comments.length },
          { id: 'history', label: t('History'), count: issue.changes.length },
          { id: 'work', label: t('Work log'), count: issue.worklogs.length },
        ]}
        active={tab}
        onChange={setTab}
      />

      {tab === 'comments' && (
        <div className="comments">
          {issue.comments.map((comment) => (
            <CommentItem key={comment.id} comment={comment} author={author(comment, comment.authorId, comment.authorLabel)} own={comment.authorId === user.id} reload={reload} />
          ))}
          {editable && (
            <div className="composer">
              <MarkdownEditor value={draft} onChange={(value) => setKept(value || null)} rows={3} placeholder={t('Add a comment… @name mentions someone, WEB-12 links an issue')} onSubmit={send} />
              <div className="row-end">
                <span className="muted">{t('Ctrl+Enter sends')}</span>
                <Button variant="primary" disabled={busy || !draft.trim()} onClick={send}>
                  {t('Comment')}
                </Button>
              </div>
            </div>
          )}
        </div>
      )}

      {tab === 'history' && (
        <div className="history">
          {issue.changes.length === 0 && <p className="muted">{t('Nothing has changed since the issue was created.')}</p>}
          {[...issue.changes].reverse().map((change) => (
            <div key={change.id} className="history-row">
              {author(change, change.actorId, change.actorLabel)}
              <span className="history-what">
                {changedField(change.field)}:{' '}
                {change.oldValue && <del>{nameShown(change.oldValue)}</del>}
                {change.oldValue && change.newValue && ' → '}
                {change.newValue && <ins>{nameShown(change.newValue)}</ins>}
                {!change.newValue && change.oldValue && ` (${t('removed')})`}
              </span>
            </div>
          ))}
        </div>
      )}

      {tab === 'work' && (
        <div className="history">
          {issue.worklogs.length === 0 && <p className="muted">{t('No time logged yet.')}</p>}
          {issue.worklogs.map((worklog) => (
            <div key={worklog.id} className="history-row">
              <Avatar user={userById(worklog.userId)} size={26} />
              <strong>{userById(worklog.userId)?.name ?? t('Someone')}</strong>
              <span className="muted">{formatDate(worklog.startedAt)}</span>
              <span className="history-what">
                <strong>{formatMinutes(worklog.minutes)}</strong> {worklog.note}
              </span>
              {worklog.userId === user.id && (
                <AskButton
                  size="sm"
                  variant="ghost"
                  icon="trash"
                  aria-label={t('Delete')}
                  question={{
                    title: t('Delete the logged time?'),
                    body: t('{time} of {date} no longer counts as time spent on {key}.', { time: formatMinutes(worklog.minutes), date: formatDate(worklog.startedAt), key: issue.key }),
                    confirm: t('Delete'),
                  }}
                  onConfirm={async () => {
                    await api.del(`/api/worklogs/${worklog.id}`);
                    reload();
                  }}
                />
              )}
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

/** One comment; its author edits it in place. */
function CommentItem({ comment, author, own, reload }: { comment: Comment; author: ReactNode; own: boolean; reload: () => void }) {
  const [draft, setDraft] = useDraft<string>(`comment:${comment.id}`);
  // An editor with a text left here earlier takes no focus: that would scroll to it and open the keyboard.
  const [editor, setEditor] = useState<'kept' | 'opened' | null>(draft === null ? null : 'kept');
  const body = draft ?? comment.body;

  function close(): void {
    setDraft(null);
    setEditor(null);
  }

  return (
    <article className="comment">
      <header>
        {author}
        {comment.updatedAt !== comment.createdAt && <span className="muted">· {t('edited')}</span>}
        {own && !editor && (
          <span className="comment-actions">
            <Button size="sm" variant="ghost" icon="edit" aria-label={t('Edit')} onClick={() => setEditor('opened')} />
            <AskButton
              size="sm"
              variant="ghost"
              icon="trash"
              aria-label={t('Delete')}
              question={{ title: t('Delete the comment?'), body: t('Your comment of {when} is removed for good.', { when: formatDateTime(comment.createdAt) }), confirm: t('Delete') }}
              onConfirm={async () => {
                await api.del(`/api/comments/${comment.id}`);
                reload();
              }}
            />
          </span>
        )}
      </header>
      {editor ? (
        <>
          <MarkdownEditor value={body} onChange={(value) => setDraft(value === comment.body ? null : value)} rows={4} autoFocus={editor === 'opened'} />
          <div className="row-end">
            <Button onClick={close}>{t('Cancel')}</Button>
            <Button
              variant="primary"
              onClick={() =>
                void attempt(() => api.patch(`/api/comments/${comment.id}`, { body })).then((saved) => {
                  // One the server refuses stays in the editor, for another try.
                  if (saved !== undefined) {
                    close();
                  }

                  reload();
                })
              }
            >
              {t('Save')}
            </Button>
          </div>
        </>
      ) : (
        <Markdown text={comment.body} />
      )}
    </article>
  );
}
