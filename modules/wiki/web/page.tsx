import { useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';

import { api } from '@/api.ts';
import type { WikiPageDetail } from '@/bindings/WikiPageDetail.ts';
import type { WikiSpace } from '@/bindings/WikiSpace.ts';
import type { WikiTreeNode } from '@/bindings/WikiTreeNode.ts';
import { GoneNotice } from '@/components/gone-notice.tsx';
import { Icon } from '@/components/icon.tsx';
import { IssueLine } from '@/components/issue-bits.tsx';
import { Button, ConfirmDialog, ErrorNote, Menu, StandingToast, Tag, attempt, copyText, type MenuItem } from '@/components/ui.tsx';
import { keepDraft } from '@/drafts.ts';
import { useHeld } from '@/held.ts';
import { countOf, formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { withOrg } from '@/links.ts';
import { Link, navigate } from '@/router.tsx';
import { useRemote, useSession, type Remote } from '@/session.tsx';

import { LinkIssueDialog, MoveDialog, TasksDialog, subtree } from './dialogs.tsx';
import { Editor } from './editor.tsx';
import { SyncConflict } from './conflict.tsx';
import { HistoryView } from './history.tsx';
import { BASE, openTasks, pagePath, useProjects } from './lib.ts';
import { LockIcon, PageBody, useAuthorName } from './parts.tsx';
import { ArticleSkeleton } from './placeholders.tsx';

export type PageMode = 'view' | 'edit' | 'history';

type AreaProps = {
  space: WikiSpace;
  pageId: number;
  mode: PageMode;
  nodes: WikiTreeNode[];
  titles: Map<string, number>;
  spaceKeys: Set<string>;
  onAdd: (parent: WikiTreeNode | null) => void;
  reloadTree: () => void;
};

/** Loads the open page and shows it, its editor or its history. */
export function PageArea({ space, pageId, mode, nodes, titles, spaceKeys, onAdd, reloadTree }: AreaProps) {
  const page: Remote<WikiPageDetail> = useRemote(
    () => api.get<WikiPageDetail>(`${BASE}/pages/${pageId}`),
    [pageId],
    (event) =>
      (event.kind.startsWith('page.') && event.payload.spaceKey === space.key) ||
      // A sync with Confluence names the space, not the pages it brought.
      (event.kind.startsWith('confluence.') && event.payload.wikiSpaceKey === space.key) ||
      (event.kind.startsWith('issue.') && (page.data?.issues.some((entry) => entry.issue.id === event.issueId) ?? false)),
  );
  const data = page.data;

  // An address can name a page of another space; the page knows where it lives.
  useEffect(() => {
    if (data && data.spaceKey !== space.key) {
      navigate(pagePath(data.spaceKey, data.id, mode === 'view' ? undefined : mode), { replace: true });
    }
  }, [data, space.key, mode]);

  if (page.error && !data) {
    return (
      <div className="panel wiki-article">
        <ErrorNote message={page.error} />
        <p>
          <Link href={`/wiki/${space.key}`}>{t('Back to the space')}</Link>
        </p>
      </div>
    );
  }

  if (!data || data.spaceKey !== space.key) {
    return <ArticleSkeleton />;
  }

  return (
    <>
      <GoneNotice name={data.title} error={page.error} />
      {mode === 'edit' ? (
        <Editor page={data} titles={titles} spaceKeys={spaceKeys} reload={page.reload} onSaved={page.set} />
      ) : mode === 'history' ? (
        <HistoryView page={data} titles={titles} spaceKeys={spaceKeys} onRestored={page.set} />
      ) : (
        <PageView page={data} nodes={nodes} titles={titles} spaceKeys={spaceKeys} onAdd={onAdd} onChanged={page.set} reload={page.reload} reloadTree={reloadTree} />
      )}
    </>
  );
}

type Heading = { id: number; level: number; text: string; element: HTMLElement };

/** The headings of the rendered body, for the table of contents. */
function useHeadings(body: string): [RefObject<HTMLDivElement | null>, Heading[]] {
  const container = useRef<HTMLDivElement>(null);
  const [headings, setHeadings] = useState<Heading[]>([]);

  useLayoutEffect(() => {
    const found = [...(container.current?.querySelectorAll<HTMLElement>('.markdown h1, .markdown h2, .markdown h3') ?? [])];

    setHeadings(found.map((element, id) => ({ id, level: Number(element.tagName.slice(1)), text: element.textContent ?? '', element })));
  }, [body]);

  return [container, headings];
}

/** Asks before deleting a page; in a space synced both ways with Confluence, also whether to move it to Confluence's trash. */
function DeleteDialog({ page, nodes, onClose }: { page: WikiPageDetail; nodes: WikiTreeNode[]; onClose: () => void }) {
  const [trash, setTrash] = useState(false);
  const below = page.children.length > 0;

  return (
    <ConfirmDialog
      title={t('Delete “{title}”?', { title: page.title })}
      body={
        <>
          {below
            ? t('The page is deleted together with everything under it ({pages} directly), with history and links. This cannot be undone.', { pages: countOf(page.children.length, 'page', 'pages') })
            : t('The page is deleted with its history and its links. This cannot be undone.')}
          {page.canTrashInSource && (
            <>
              <label className="check wiki-delete-trash">
                <input type="checkbox" checked={trash} onChange={(event) => setTrash(event.target.checked)} />
                <span>{below ? t('Also move these pages to the Confluence trash') : t('Also move it to the Confluence trash?')}</span>
              </label>
              <span className="muted wiki-delete-note">
                {trash
                  ? below
                    ? t('The next sync with Confluence moves them to its trash; team-hub never deletes them there for good, and they can be restored for as long as Confluence keeps them in its trash.')
                    : t('The next sync with Confluence moves it to its trash; team-hub never deletes it there for good, and it can be restored for as long as Confluence keeps it in its trash.')
                  : below
                    ? t('Confluence keeps them, and a sync does not bring them back here.')
                    : t('Confluence keeps it, and a sync does not bring it back here.')}
              </span>
            </>
          )}
        </>
      }
      confirm={below ? t('Delete with the pages under it') : t('Delete page')}
      danger
      onClose={onClose}
      onConfirm={async () => {
        await api.del(`${BASE}/pages/${page.id}?recursive=${below}${trash ? '&trash=true' : ''}`);
        subtree(nodes, page.id).forEach((id) => keepDraft(`wiki:${id}`, null));
        navigate(page.parentId !== null ? pagePath(page.spaceKey, page.parentId) : `/wiki/${page.spaceKey}`);
      }}
    />
  );
}

type ViewProps = {
  page: WikiPageDetail;
  nodes: WikiTreeNode[];
  titles: Map<string, number>;
  spaceKeys: Set<string>;
  onAdd: (parent: WikiTreeNode | null) => void;
  onChanged: (page: WikiPageDetail) => void;
  reload: () => Promise<void>;
  reloadTree: () => void;
};

function PageView({ page, nodes, titles, spaceKeys, onAdd, onChanged, reload, reloadTree }: ViewProps) {
  const { boot } = useSession();
  const authorName = useAuthorName();
  const [dialog, setDialog] = useState<'move' | 'tasks' | 'link' | 'delete' | 'detach' | null>(null);
  // The version somebody reads stays on screen when the page is saved elsewhere, until they ask for the
  // new one. What they do to the page (issues from its tasks, say) starts from the latest: `page`.
  const held = useHeld(page.id, page, (version) => version.body);
  const read = held.shown;
  const [container, headings] = useHeadings(read.body);
  const projects = useProjects(page.issues.map((entry) => entry.issue.projectKey));
  const node = nodes.find((candidate) => candidate.id === page.id);
  const siblings = nodes.filter((candidate) => candidate.parentId === page.parentId);
  const place = siblings.findIndex((candidate) => candidate.id === page.id);
  const editable = page.space.canEdit;
  const writable = editable && !page.locked;
  // A page synced with Confluence sits where Confluence puts it, even when it can be edited here.
  const movable = writable && page.sourceId === null;
  const tasks = useMemo(
    () =>
      openTasks(
        page.body,
        boot.projects.map((project) => project.key),
      ),
    [page.body, boot.projects],
  );
  const top = Math.min(...headings.map((heading) => heading.level));

  async function shift(by: number): Promise<void> {
    await attempt(() => api.post(`${BASE}/pages/${page.id}/move`, { parentId: page.parentId, position: place + by }));
    reloadTree();
  }

  const actions: MenuItem[] = [
    { label: t('New page under this one'), icon: 'plus', onSelect: () => onAdd(node ?? null), disabled: !editable || !node },
    { label: t('Move…'), icon: 'folder', onSelect: () => setDialog('move'), disabled: !movable || !node },
    { label: t('Move up'), icon: 'chevronUp', onSelect: () => void shift(-1), disabled: !movable || place <= 0 },
    { label: t('Move down'), icon: 'chevronDown', onSelect: () => void shift(1), disabled: !movable || place < 0 || place >= siblings.length - 1 },
    { label: t('Link an issue'), icon: 'link', onSelect: () => setDialog('link'), disabled: !editable },
    { label: t('Create issues from tasks'), icon: 'check', onSelect: () => setDialog('tasks'), disabled: !writable || tasks.length === 0 },
    { label: t('Detach from Confluence'), icon: 'x', onSelect: () => setDialog('detach'), disabled: !editable || page.sourceId === null },
    { label: t('Copy link'), icon: 'copy', onSelect: () => void copyText(`${window.location.origin}${withOrg(pagePath(page.spaceKey, page.id), boot.org?.id ?? null)}`) },
    { label: t('Delete page'), icon: 'trash', danger: true, onSelect: () => setDialog('delete'), disabled: !editable },
  ];

  return (
    <article className="panel wiki-article">
      {page.breadcrumbs.length > 0 && (
        <nav className="crumbs wiki-crumbs" aria-label={t('Parent pages')}>
          {page.breadcrumbs.map((crumb) => (
            <span key={crumb.id} className="wiki-crumb">
              <Link href={pagePath(page.spaceKey, crumb.id)}>{crumb.title}</Link>
              <Icon name="chevronRight" size={12} />
            </span>
          ))}
        </nav>
      )}

      <header className="wiki-head">
        <h1 className="wiki-title">{page.title}</h1>
        <div className="wiki-head-actions">
          {writable && (
            <Button variant="primary" icon="edit" onClick={() => navigate(pagePath(page.spaceKey, page.id, 'edit'))}>
              {t('Edit')}
            </Button>
          )}
          <Button icon="history" onClick={() => navigate(pagePath(page.spaceKey, page.id, 'history'))}>
            {t('History')}
          </Button>
          <Menu label={t('Page actions')} items={actions} />
        </div>
      </header>

      <p className="muted wiki-meta">
        {t('Last edited by {name}', { name: authorName(read.updatedBy, read.sourceId !== null ? 'Confluence' : null) })}
        {' · '}
        <span title={formatDateTime(read.updatedAt)}>{timeAgo(read.updatedAt)}</span>
        {' · '}
        <Link href={pagePath(page.spaceKey, page.id, 'history')}>{t('version {version}', { version: read.version })}</Link>
      </p>

      {(page.locked || page.lockedReason !== null) && (
        <div className="wiki-lock" role="note">
          <Icon name={page.locked ? 'lock' : 'alert'} />
          <span className="wiki-lock-text">
            {page.lockedReason ? translateServer(page.lockedReason) : t('This page mirrors Confluence and cannot be edited here. Changes made in Confluence arrive with the next sync.')}
          </span>
          {page.sourceUrl && (
            <a href={page.sourceUrl} target="_blank" rel="noreferrer noopener" className="wiki-lock-source">
              {t('Open in Confluence')} <Icon name="external" size={13} />
            </a>
          )}
          {editable && <Button onClick={() => setDialog('detach')}>{page.locked ? t('Detach to edit') : t('Detach')}</Button>}
        </div>
      )}

      {/* A page whose edits Confluence did not take may be in conflict with it: both versions, and an owner's choice. */}
      {page.sourceId !== null && page.lockedReason !== null && (
        <SyncConflict
          pageId={page.id}
          spaceKey={page.spaceKey}
          version={page.version}
          titles={titles}
          spaceKeys={spaceKeys}
          onResolved={() => {
            // The version chosen here is shown at once.
            void reload().then(held.show);
            reloadTree();
          }}
        />
      )}

      <div className={headings.length >= 3 ? 'wiki-content wiki-content-toc' : 'wiki-content'}>
        <div className="wiki-body" ref={container}>
          <PageBody body={read.body} spaceKey={page.spaceKey} titles={titles} spaceKeys={spaceKeys} />
        </div>
        {headings.length >= 3 && (
          <nav className="wiki-toc" aria-label={t('On this page')}>
            <strong>{t('On this page')}</strong>
            {headings.map((heading) => (
              <button key={heading.id} type="button" className="wiki-toc-item" style={{ paddingLeft: (heading.level - top) * 12 }} onClick={() => heading.element.scrollIntoView({ behavior: 'smooth', block: 'start' })}>
                {heading.text}
              </button>
            ))}
          </nav>
        )}
      </div>

      {held.newer && <StandingToast text={t('“{title}” has a newer version.', { title: page.title })} action={{ label: t('Show'), run: held.show }} onClose={held.close} />}

      {writable && tasks.length > 0 && (
        <div className="wiki-tasks-bar">
          <Icon name="check" />
          <span>{tasks.length === 1 ? t('1 open task on this page is not an issue yet.') : t('{count} open tasks on this page are not issues yet.', { count: tasks.length })}</span>
          <Button size="sm" onClick={() => setDialog('tasks')}>
            {t('Create issues')}
          </Button>
        </div>
      )}

      {page.children.length > 0 && (
        <section className="wiki-section">
          <div className="section-head">
            <h3>{t('Pages under this one')}</h3>
            <span className="tab-count">{page.children.length}</span>
          </div>
          <ul className="wiki-links">
            {page.children.map((child) => (
              <li key={child.id}>
                <Icon name="page" size={14} />
                <Link href={pagePath(page.spaceKey, child.id)}>{child.title}</Link>
                {child.locked && <LockIcon />}
                <span className="muted">{timeAgo(child.updatedAt)}</span>
              </li>
            ))}
          </ul>
        </section>
      )}

      <section className="wiki-section">
        <div className="section-head">
          <h3>{t('Issues')}</h3>
          <span className="tab-count">{page.issues.length}</span>
          <span className="filter-spacer" />
          {editable && (
            <Button size="sm" variant="ghost" icon="link" onClick={() => setDialog('link')}>
              {t('Link an issue')}
            </Button>
          )}
        </div>
        {page.issues.length === 0 && <p className="muted">{t('No issue is linked. Mention a key such as WEB-12 in the text, or link an issue here.')}</p>}
        <div className="wiki-issues">
          {page.issues.map(({ issue, relation }) => (
            <IssueLine
              key={issue.id}
              issue={issue}
              project={projects[issue.projectKey]}
              compact
              trailing={
                relation === 'documents' ? (
                  <>
                    <Tag tone="blue" title={t('Linked by hand; stays until removed')}>
                      {t('linked')}
                    </Tag>
                    {editable && (
                      <Button
                        size="sm"
                        variant="ghost"
                        icon="x"
                        aria-label={t('Remove the link to {key}', { key: issue.key })}
                        title={t('Remove the link to {key}', { key: issue.key })}
                        onClick={() => void attempt(() => api.del<WikiPageDetail>(`${BASE}/pages/${page.id}/issues/${issue.key}`)).then((updated) => updated && onChanged(updated))}
                      />
                    )}
                  </>
                ) : (
                  <Tag title={t('The text of the page mentions this issue')}>{t('mentioned')}</Tag>
                )
              }
            />
          ))}
        </div>
      </section>

      {page.backlinks.length > 0 && (
        <section className="wiki-section">
          <div className="section-head">
            <h3>{t('Linked from')}</h3>
            <span className="tab-count">{page.backlinks.length}</span>
          </div>
          <ul className="wiki-links">
            {page.backlinks.map((link) => (
              <li key={link.pageId}>
                <Icon name="page" size={14} />
                <Link href={pagePath(link.spaceKey, link.pageId)}>{link.title}</Link>
                {link.spaceKey !== page.spaceKey && <Tag>{link.spaceKey}</Tag>}
              </li>
            ))}
          </ul>
        </section>
      )}

      {dialog === 'move' && node && <MoveDialog page={node} nodes={nodes} onClose={() => setDialog(null)} onMoved={reloadTree} />}
      {dialog === 'tasks' && (
        <TasksDialog
          page={page}
          onClose={() => setDialog(null)}
          onDone={(updated) => {
            // The keys of the new issues are written into the text.
            held.writing(updated.body);
            onChanged(updated);
          }}
        />
      )}
      {dialog === 'link' && <LinkIssueDialog page={page} onClose={() => setDialog(null)} onDone={onChanged} />}
      {dialog === 'detach' && (
        <ConfirmDialog
          title={t('Detach “{title}” from Confluence?', { title: page.title })}
          body={t('The page becomes an ordinary page that can be edited here. From then on a sync no longer updates it, even when it changes in Confluence. This cannot be undone.')}
          confirm={t('Detach')}
          onClose={() => setDialog(null)}
          onConfirm={async () => {
            onChanged(await api.post<WikiPageDetail>(`${BASE}/pages/${page.id}/detach`, {}));
            reloadTree();
          }}
        />
      )}
      {dialog === 'delete' && <DeleteDialog page={page} nodes={nodes} onClose={() => setDialog(null)} />}
    </article>
  );
}
