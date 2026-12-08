import { api } from '@/api.ts';
import type { ConversationKind } from '@/bindings/ConversationKind.ts';
import type { GithubPrConversation } from '@/bindings/GithubPrConversation.ts';
import type { GithubPrConversationEntry } from '@/bindings/GithubPrConversationEntry.ts';
import { Markdown } from '@/components/markdown.tsx';
import { Spinner, Tag } from '@/components/ui.tsx';
import { formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { useRemote } from '@/session.tsx';

/** What a review says, as a tag; a plain comment has none. */
const VERDICT: Partial<Record<ConversationKind, { label: string; tone: 'green' | 'amber' | 'neutral' }>> = {
  approved: { label: 'approved these changes', tone: 'green' },
  changes_requested: { label: 'requested changes', tone: 'amber' },
  commented: { label: 'reviewed', tone: 'neutral' },
  dismissed: { label: 'review dismissed', tone: 'neutral' },
};

/**
 * What has been said on a pull request: its comments and reviews, read from GitHub when the page
 * opens, loaded apart from the rest of the page. Comments on lines of the diff stay on GitHub.
 */
export function PullConversation({ id, url }: { id: number; url: string }) {
  const conversation = useRemote(() => api.get<GithubPrConversation>(`/api/m/github/pulls/${id}/conversation`), [id]);
  const unread = (error: string) => <p className="muted">{t('Read from GitHub, which could not be asked: {reason}', { reason: translateServer(error) })}</p>;
  const data = conversation.data;

  return (
    <section className="panel pr-section">
      <header className="panel-head">
        <h2>{t('Conversation')}</h2>
        {data && !data.error && <span className="tab-count">{data.entries.length}</span>}
      </header>
      {conversation.error && !data ? (
        unread(conversation.error)
      ) : !data ? (
        <Spinner />
      ) : (
        <>
          {data.error && unread(data.error)}
          {data.entries.length === 0 && !data.error && <p className="muted">{t('No comments or reviews yet.')}</p>}
          {data.entries.map((entry, index) => (
            <Said key={`${entry.at}-${index}`} entry={entry} />
          ))}
          {data.truncated && (
            <p className="muted">
              {t('Only the oldest comments and reviews are shown.')}{' '}
              <a href={url} target="_blank" rel="noreferrer">
                {t('The whole conversation on GitHub')}
              </a>
            </p>
          )}
        </>
      )}
    </section>
  );
}

function Said({ entry }: { entry: GithubPrConversationEntry }) {
  const verdict = VERDICT[entry.kind];
  const when = <span title={formatDateTime(entry.at)}>{timeAgo(entry.at)}</span>;

  return (
    <article className="pr-said">
      <header className="pr-said-head">
        {entry.avatarUrl && <img className="avatar" src={entry.avatarUrl} width={20} height={20} alt="" loading="lazy" referrerPolicy="no-referrer" />}
        <strong>{entry.author ?? t('Deleted account')}</strong>
        {verdict && <Tag tone={verdict.tone}>{t(verdict.label)}</Tag>}
        {entry.url ? (
          <a href={entry.url} target="_blank" rel="noreferrer" className="muted">
            {when}
          </a>
        ) : (
          <span className="muted">{when}</span>
        )}
      </header>
      {entry.body.trim() && <Markdown text={entry.body} />}
    </article>
  );
}
