import { api } from '@/api.ts';
import type { ConversationKind } from '@/bindings/ConversationKind.ts';
import type { GithubPr } from '@/bindings/GithubPr.ts';
import type { GithubPrConversation } from '@/bindings/GithubPrConversation.ts';
import type { GithubPrConversationEntry } from '@/bindings/GithubPrConversationEntry.ts';
import type { ReviewEvent } from '@/bindings/ReviewEvent.ts';
import { Markdown } from '@/components/markdown.tsx';
import { Button, Skeleton, SkeletonGroup, SkeletonText, Tag, useBusy } from '@/components/ui.tsx';
import { useDraft } from '@/drafts.ts';
import { formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link } from '@/router.tsx';
import { useRemote } from '@/session.tsx';

import { whyNoVerdict } from './reply-rules.ts';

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
 * Whoever may edit the project's issues answers below it, as their own GitHub account.
 */
export function PullConversation({ pr, headSha, onReviewed }: { pr: GithubPr; headSha: string | null; onReviewed: () => void }) {
  const { id, url } = pr;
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
        <SkeletonGroup>
          {[2, 3].map((lines) => (
            <article key={lines} className="pr-said">
              <header className="pr-said-head">
                <Skeleton width={20} height={20} round />
                <Skeleton width={110} />
                <Skeleton width={56} />
              </header>
              <SkeletonText lines={lines} />
            </article>
          ))}
        </SkeletonGroup>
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
          {data.canReply && (
            <Reply
              pr={pr}
              headSha={headSha}
              login={data.login}
              onSent={(review) => {
                void conversation.reload();

                if (review) {
                  onReviewed();
                }
              }}
              onFailed={() => void conversation.reload()}
            />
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

/**
 * A comment, an approval or a request for changes, sent as the person's own GitHub account; with
 * none linked, the controls stay off and say where to link one. The review is of the head this
 * page shows: the server refuses it once commits came after it.
 */
function Reply({
  pr,
  headSha,
  login,
  onSent,
  onFailed,
}: {
  pr: GithubPr;
  headSha: string | null;
  login: string | null;
  onSent: (review: boolean) => void;
  onFailed: () => void;
}) {
  const [draft, setDraft] = useDraft<string>(`reply:${pr.id}`);
  const body = draft ?? '';
  const [busy, run] = useBusy();
  const linked = login !== null;
  const empty = body.trim() === '';
  // Said before anyone tries, in the server's own words.
  const refusal = whyNoVerdict(pr, login);
  const noVerdict = refusal === null ? null : translateServer(refusal);
  const send = (path: string, payload: object, done: string, review: boolean) =>
    void run(async () => {
      try {
        await api.post(path, payload);
      } catch (error) {
        // GitHub may have taken it without saying so: show the conversation as it is now, and
        // keep the text in case it has to be sent again.
        onFailed();
        throw error;
      }

      setDraft(null);
      onSent(review);
    }, done);
  const review = (event: ReviewEvent, done: string) => send(`/api/m/github/pulls/${pr.id}/reviews`, { event, body, headSha }, done, true);

  return (
    <div className="pr-reply">
      {!linked && (
        <p className="muted">
          {t('Comments and reviews from here are sent as your own GitHub account.')} <Link href="/settings/profile">{t('Link it in Settings → Profile')}</Link>
        </p>
      )}
      <textarea
        className="input"
        rows={4}
        value={body}
        disabled={!linked || busy}
        placeholder={login !== null ? t('Leave a comment as {login}', { login }) : undefined}
        aria-label={t('Comment')}
        onChange={(event) => setDraft(event.target.value || null)}
      />
      {noVerdict && <p className="muted">{noVerdict}</p>}
      <div className="pr-reply-actions">
        <Button disabled={!linked || busy || empty} onClick={() => send(`/api/m/github/pulls/${pr.id}/comments`, { body }, t('Comment sent'), false)}>
          {t('Comment')}
        </Button>
        <Button disabled={!linked || busy || noVerdict !== null || empty} title={noVerdict ?? (empty ? t('Write what to change first') : undefined)} onClick={() => review('REQUEST_CHANGES', t('Changes requested'))}>
          {t('Request changes')}
        </Button>
        <Button variant="primary" disabled={!linked || busy || noVerdict !== null} title={noVerdict ?? undefined} onClick={() => review('APPROVE', t('Approved'))}>
          {t('Approve')}
        </Button>
      </div>
    </div>
  );
}
