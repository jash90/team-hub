// Skeletons in the shape of the knowledge base's pages, shown while a space or a page loads
// for the first time (see `@/components/ui/skeleton.tsx` for when to show them).

import { Skeleton, SkeletonGroup, SkeletonText } from '@/components/ui.tsx';

/** A page: its title over a block of text, in the article panel. */
export function ArticleSkeleton({ lines = 8 }: { lines?: number }) {
  return (
    <SkeletonGroup className="panel wiki-article">
      <Skeleton width="50%" height={26} />
      <SkeletonText lines={lines} />
    </SkeletonGroup>
  );
}

/** A space: the bar on top, the page tree at the side (unless hidden) and the page beside it. */
export function SpaceSkeleton({ treeHidden }: { treeHidden: boolean }) {
  return (
    <SkeletonGroup className="view wiki">
      <div className="wiki-bar">
        <Skeleton width={80} height={30} />
        <Skeleton width={220} height={16} />
      </div>
      <div className={treeHidden ? 'wiki-layout wiki-layout-full' : 'wiki-layout'}>
        {!treeHidden && (
          <div className="panel wiki-tree">
            <SkeletonText lines={7} />
          </div>
        )}
        <div className="wiki-main">
          <ArticleSkeleton />
        </div>
      </div>
    </SkeletonGroup>
  );
}
