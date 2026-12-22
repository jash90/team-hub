import { useState } from 'react';

import { api } from '@/api.ts';
import type { ConfluenceConflict } from '@/bindings/ConfluenceConflict.ts';
import type { ConfluenceKeep } from '@/bindings/ConfluenceKeep.ts';
import type { ConfluenceResolved } from '@/bindings/ConfluenceResolved.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, ConfirmDialog, nameShown, toast } from '@/components/ui.tsx';
import { formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { useRemote, type LiveEvent } from '@/session.tsx';

import { DiffView, PageBody } from './parts.tsx';

/** Where the Confluence module answers; the knowledge base only shows what it says. */
const CONFLUENCE = '/api/m/confluence';

type Bodies = { titles: Map<string, number>; spaceKeys: Set<string> };

type ViewProps = Bodies & {
  conflict: ConfluenceConflict;
  /** Asks which side stays: an owner's choice, confirmed in a dialog. */
  onChoose: (keep: ConfluenceKeep) => void;
};

/**
 * Whether a live event may have changed the conflict of a page of the space `spaceKey`: a sync of
 * that space reads Confluence again, and can hold the page against a newer version without the
 * page itself changing.
 */
export function rereadsConflict(event: LiveEvent, spaceKey: string): boolean {
  return event.kind === 'confluence.imported' && event.payload.wikiSpaceKey === spaceKey;
}

/**
 * Keeps one side of a conflict. When the module refuses (most often because a sync read Confluence
 * again since), `reread` runs before the error is shown, so what is shown next is what a retry
 * resolves rather than the comparison it was just refused for.
 */
export async function keepSide(post: () => Promise<ConfluenceResolved>, reread: () => void): Promise<ConfluenceResolved> {
  try {
    return await post();
  } catch (error) {
    reread();
    throw error;
  }
}

/** Why the edits made here cannot be kept, if they cannot. */
function editsBlocked(conflict: ConfluenceConflict): string | undefined {
  if (!conflict.twoWay) {
    return t('The space is not synced both ways with Confluence, so the edits made here cannot go there.');
  }

  return conflict.editsRefused !== null ? translateServer(conflict.editsRefused) : undefined;
}

/** Who edited the page here, as one phrase. */
function editorsOf(conflict: ConfluenceConflict): string {
  return conflict.editors.length > 0 ? conflict.editors.map(nameShown).join(', ') : t('Someone');
}

/** Whether Confluence's version was read: only then is there anything to compare it with. */
function isReadable(conflict: ConfluenceConflict): boolean {
  return conflict.remoteVersion !== null && conflict.remoteBody !== null;
}

type ComparisonProps = Bodies & { conflict: ConfluenceConflict; shown: 'side' | 'lines' };

/**
 * Both versions side by side, or the lines that differ. When Confluence's version could not be read
 * there are no lines to show (compared with nothing, every line would read as only here, as if
 * Confluence's page were empty): the versions are side by side, Confluence's saying it was not read.
 */
export function ConflictComparison({ conflict, shown, titles, spaceKeys }: ComparisonProps) {
  const readable = isReadable(conflict);

  if (shown === 'lines' && readable) {
    return (
      <div className="wiki-sync-conflict-lines">
        <p className="muted">{t('Lines marked + are only here; lines marked − are only in Confluence.')}</p>
        <DiffView lines={conflict.lines} />
      </div>
    );
  }

  return (
    <div className="wiki-sync-conflict-sides">
      <div className="wiki-sync-conflict-side">
        <h3>{t('Here (version {version})', { version: conflict.localVersion })}</h3>
        <div className="wiki-body">
          <PageBody body={conflict.localBody} spaceKey={conflict.wikiSpaceKey} titles={titles} spaceKeys={spaceKeys} />
        </div>
      </div>
      <div className="wiki-sync-conflict-side">
        <h3>{readable ? t('In Confluence (version {version})', { version: conflict.remoteVersion ?? 0 }) : t('In Confluence')}</h3>
        <div className="wiki-body">
          {readable ? (
            <PageBody body={conflict.remoteBody ?? ''} spaceKey={conflict.wikiSpaceKey} titles={titles} spaceKeys={spaceKeys} />
          ) : (
            <p className="muted">{t('Confluence’s version could not be read. Sync the space again to compare both versions.')}</p>
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * A page changed both here and in Confluence (two-way sync, TEAM-58): both versions, side by side
 * or as the lines that differ, and for an owner the choice of which one stays. Everyone who may see
 * the page sees the comparison; whoever may not resolve it is told who can.
 */
export function SyncConflictView({ conflict, titles, spaceKeys, onChoose }: ViewProps) {
  const [shown, setShown] = useState<'side' | 'lines'>('side');
  const readable = isReadable(conflict);
  const blocked = editsBlocked(conflict);
  const found = conflict.foundBy
    ? t('Found by the sync {name} ran {when}.', { name: nameShown(conflict.foundBy), when: timeAgo(conflict.since) })
    : t('Found by a sync {when}.', { when: timeAgo(conflict.since) });

  return (
    <section className="wiki-sync-conflict" aria-label={t('Changed here and in Confluence')}>
      <div className="wiki-sync-conflict-head">
        <Icon name="alert" />
        <div className="wiki-sync-conflict-text">
          <strong>{t('Changed here and in Confluence')}</strong>
          <span>
            {t('{names} edited this page here, starting from Confluence’s version {base}, while it changed in Confluence.', { names: editorsOf(conflict), base: conflict.baseVersion })}{' '}
            <span title={formatDateTime(conflict.since)}>{found}</span>
          </span>
        </div>
        {/* Lines that differ only from a version that was read. */}
        {readable && (
          <div className="wiki-sync-conflict-toggle" role="group" aria-label={t('How to compare')}>
            <Button size="sm" variant={shown === 'side' ? 'primary' : 'ghost'} aria-pressed={shown === 'side'} onClick={() => setShown('side')}>
              {t('Side by side')}
            </Button>
            <Button size="sm" variant={shown === 'lines' ? 'primary' : 'ghost'} aria-pressed={shown === 'lines'} onClick={() => setShown('lines')}>
              {t('Lines that differ')}
            </Button>
          </div>
        )}
      </div>

      <ConflictComparison conflict={conflict} shown={shown} titles={titles} spaceKeys={spaceKeys} />

      {conflict.canResolve ? (
        readable && (
          <div className="wiki-sync-conflict-actions">
            <Button onClick={() => onChoose('confluence')}>{t('Keep Confluence’s version')}</Button>
            <Button variant="primary" disabled={blocked !== undefined} title={blocked} onClick={() => onChoose('team-hub')}>
              {t('Keep the edits made here')}
            </Button>
          </div>
        )
      ) : (
        <p className="muted wiki-sync-conflict-note">{t('An owner of the organization chooses which version stays.')}</p>
      )}
    </section>
  );
}

type Props = Bodies & {
  pageId: number;
  /** The page's space here: a sync of it may hold the page against a newer version of Confluence's. */
  spaceKey: string;
  /** Changes whenever the page does, so the comparison is read again. */
  version: number;
  onResolved: () => void;
};

/** Reads the conflict of a page synced with Confluence, and shows it when there is one. */
export function SyncConflict({ pageId, spaceKey, version, titles, spaceKeys, onResolved }: Props) {
  const conflict = useRemote(
    () => api.get<ConfluenceConflict | null>(`${CONFLUENCE}/pages/${pageId}/conflict`),
    [pageId, version],
    (event) => rereadsConflict(event, spaceKey),
  );
  const [choosing, setChoosing] = useState<ConfluenceKeep | null>(null);
  const data = conflict.data;

  // No conflict, or none to show: the page's own notice says why it is locked.
  if (!data) {
    return null;
  }

  const remoteVersion = data.remoteVersion ?? 0;

  return (
    <>
      <SyncConflictView conflict={data} titles={titles} spaceKeys={spaceKeys} onChoose={setChoosing} />
      {choosing !== null && (
        <ConfirmDialog
          title={choosing === 'confluence' ? t('Keep Confluence’s version?') : t('Keep the edits made here?')}
          body={
            choosing === 'confluence'
              ? t('Confluence’s version becomes the newest version of the page. The edits made here are not lost: they stay in the page’s history as version {version}.', { version: data.localVersion })
              : t('They go to Confluence with the next sync, on top of Confluence’s version {version}. If Confluence changes the page again before that, the sync holds it again and both versions can be compared once more.', { version: remoteVersion })
          }
          confirm={choosing === 'confluence' ? t('Keep Confluence’s version') : t('Keep the edits made here')}
          onClose={() => setChoosing(null)}
          onConfirm={async () => {
            const resolved = await keepSide(
              () => api.post<ConfluenceResolved>(`${CONFLUENCE}/pages/${pageId}/conflict`, { keep: choosing, remoteVersion }),
              () => {
                setChoosing(null);
                void conflict.reload();
              },
            );

            toast(
              resolved.kept === 'confluence'
                ? t('Confluence’s version is kept; the edits made here are version {version} in the history', { version: resolved.editsVersion })
                : t('The edits made here go to Confluence with the next sync'),
            );
            onResolved();
          }}
        />
      )}
    </>
  );
}
