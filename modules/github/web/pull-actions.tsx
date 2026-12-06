import { useState } from 'react';

import { api } from '@/api.ts';
import type { GithubMerged } from '@/bindings/GithubMerged.ts';
import type { GithubPr } from '@/bindings/GithubPr.ts';
import type { GithubPrActions } from '@/bindings/GithubPrActions.ts';
import type { MergeMethod } from '@/bindings/MergeMethod.ts';
import { Button, ConfirmDialog, Dialog, attempt, toast, useBusy } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';

const METHOD_TEXT: Record<MergeMethod, { label: string; hint: string }> = {
  squash: { label: 'Squash and merge', hint: 'All its commits become one commit on {base}.' },
  merge: { label: 'Create a merge commit', hint: 'Its commits are kept, joined to {base} by a merge commit.' },
  rebase: { label: 'Rebase and merge', hint: 'Its commits are replayed one by one onto {base}.' },
};

/**
 * Merge, close and reopen, for someone who may edit the project's issues. What GitHub would refuse
 * is said before anyone tries: a draft, a conflict, branch rules.
 */
export function PullActions({ pr, actions, headSha, onDone }: { pr: GithubPr; actions: GithubPrActions | null; headSha: string | null; onDone: () => void }) {
  const [dialog, setDialog] = useState<'merge' | 'close' | null>(null);

  if (!actions?.allowed || pr.state === 'merged') {
    return null;
  }

  const setOpen = (open: boolean) =>
    api.post(`/api/m/github/pulls/${pr.id}/state`, { open }).then(() => onDone());

  if (pr.state === 'closed') {
    return (
      <Button icon="refresh" onClick={() => void attempt(() => setOpen(true), t('#{number} reopened', { number: pr.number }))}>
        {t('Reopen')}
      </Button>
    );
  }

  const blocked = actions.blocked ?? (actions.methods.length === 0 ? 'The repository allows no way of merging' : null);

  return (
    <>
      <div className="pr-actions">
        <Button variant="primary" icon="merge" disabled={blocked !== null} title={blocked ? t(blocked) : undefined} onClick={() => setDialog('merge')}>
          {t('Merge')}
        </Button>
        <Button onClick={() => setDialog('close')}>{t('Close')}</Button>
      </div>
      {blocked && <p className="pr-blocked muted">{t(blocked)}</p>}
      {dialog === 'merge' && <MergeDialog pr={pr} methods={actions.methods} headSha={headSha} onClose={() => setDialog(null)} onDone={onDone} />}
      {dialog === 'close' && (
        <ConfirmDialog
          title={t('Close #{number}?', { number: pr.number })}
          body={t('It is closed on GitHub without merging. It can be reopened later.')}
          confirm={t('Close')}
          danger
          onConfirm={() => attempt(() => setOpen(false), t('#{number} closed', { number: pr.number })).then(() => undefined)}
          onClose={() => setDialog(null)}
        />
      )}
    </>
  );
}

function MergeDialog({ pr, methods, headSha, onClose, onDone }: { pr: GithubPr; methods: MergeMethod[]; headSha: string | null; onClose: () => void; onDone: () => void }) {
  const [method, setMethod] = useState<MergeMethod>(methods[0] ?? 'squash');
  const [deleteBranch, setDeleteBranch] = useState(true);
  const [busy, run] = useBusy();
  const merge = () =>
    void run(async () => {
      // The head this page shows: GitHub refuses the merge if commits came after it.
      const merged = await api.post<GithubMerged>(`/api/m/github/pulls/${pr.id}/merge`, { method, deleteBranch, headSha });

      toast(merged.branchDeleted ? t('#{number} merged, branch {branch} deleted', { number: pr.number, branch: pr.headRef }) : t('#{number} merged', { number: pr.number }));

      if (merged.branchError) {
        toast(t('The branch was kept: {reason}', { reason: translateServer(merged.branchError) }), 'error');
      }

      onClose();
      onDone();
    });

  return (
    <Dialog
      title={t('Merge #{number}', { number: pr.number })}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" disabled={busy} onClick={merge}>
            {t(METHOD_TEXT[method].label)}
          </Button>
        </>
      }
    >
      <p className="dialog-text">{t('{head} into {base}', { head: pr.headRef, base: pr.baseRef })}</p>
      <div className="pr-merge-methods">
        {methods.map((choice) => (
          <label key={choice} className="pr-merge-method">
            <input type="radio" name="pr-merge-method" checked={method === choice} onChange={() => setMethod(choice)} />
            <span>
              <strong>{t(METHOD_TEXT[choice].label)}</strong>
              <span className="muted">{t(METHOD_TEXT[choice].hint, { base: pr.baseRef })}</span>
            </span>
          </label>
        ))}
      </div>
      <label className="check">
        <input type="checkbox" checked={deleteBranch} onChange={(event) => setDeleteBranch(event.target.checked)} />
        <span>{t('Delete the branch {branch} afterwards', { branch: pr.headRef })}</span>
      </label>
    </Dialog>
  );
}
