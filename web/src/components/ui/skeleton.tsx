// Placeholders in the shape of what is coming, shown while a page or a section loads for the
// first time. They stand in for content, not for work: a running import or a submit keeps its
// spinner.
//
// Show them on `!remote.data && !remote.error`, never on `remote.loading`: `useRemote` keeps the
// old data while it reloads (a live event, a write), and `loading` is true then too, so keying
// on it would blank the page into placeholders on every reload.
//
// Assistive technology hears "Loading…" once per group, not once per shape: every composite
// below wraps itself in a busy group, unless it already sits inside one (`SkeletonGroup`).

import { createContext, useContext, type ReactNode } from 'react';

import { t } from '../../i18n/index.ts';

type Size = number | string;

const InGroup = createContext(false);

// Fixed widths, so that rows differ from one another and from one render to the next do not.
const TITLE_WIDTHS = ['62%', '48%', '71%', '55%', '40%', '66%'];
const LINE_WIDTHS = ['100%', '96%', '92%', '98%'];
const CELL_WIDTHS = ['70%', '52%', '84%', '60%', '45%'];

function classes(...names: (string | false | undefined)[]): string {
  return names.filter(Boolean).join(' ');
}

/** One grey block standing in for a piece of content; hidden from assistive technology. */
export function Skeleton({ width, height, round, className }: { width?: Size; height?: Size; round?: boolean; className?: string }) {
  return <span className={classes('skeleton', round && 'skeleton-round', className)} style={{ width, height }} aria-hidden="true" />;
}

/**
 * Marks what it holds as loading: busy for assistive technology, which reads `label`
 * ("Loading…" unless told otherwise) once. Composites inside it add no label of their own.
 */
export function SkeletonGroup({ label, className, children }: { label?: string; className?: string; children: ReactNode }) {
  if (useContext(InGroup)) {
    return <div className={className}>{children}</div>;
  }

  return (
    <div className={classes('skeleton-group', className)} aria-busy="true">
      <span className="visually-hidden">{label ?? t('Loading…')}</span>
      <InGroup.Provider value>{children}</InGroup.Provider>
    </div>
  );
}

/** A block of text: `lines` lines, the last one shorter. */
export function SkeletonText({ lines = 3, label }: { lines?: number; label?: string }) {
  return (
    <SkeletonGroup label={label} className="skeleton-text">
      {Array.from({ length: lines }, (_, index) => (
        <Skeleton key={index} className="skeleton-line" width={index === lines - 1 && lines > 1 ? '60%' : LINE_WIDTHS[index % LINE_WIDTHS.length]} />
      ))}
    </SkeletonGroup>
  );
}

/** List rows like an issue line: type, key, title, a tag and an avatar. */
export function SkeletonRows({ rows = 5, label }: { rows?: number; label?: string }) {
  return (
    <SkeletonGroup label={label} className="skeleton-rows">
      {Array.from({ length: rows }, (_, index) => (
        <div key={index} className="skeleton-row">
          <Skeleton width={16} height={16} />
          <Skeleton width={56} />
          <Skeleton className="skeleton-grow" width={TITLE_WIDTHS[index % TITLE_WIDTHS.length]} />
          <Skeleton width={44} height={18} round />
          <Skeleton width={22} height={22} round />
        </div>
      ))}
    </SkeletonGroup>
  );
}

/** A card: a heading and a few lines under it. */
export function SkeletonCard({ lines = 2, label }: { lines?: number; label?: string }) {
  return (
    <SkeletonGroup label={label} className="skeleton-card">
      <Skeleton width="40%" height={14} />
      <SkeletonText lines={lines} />
    </SkeletonGroup>
  );
}

/** `count` cards side by side, wrapping as the width runs out. */
export function SkeletonCards({ count = 3, lines = 2, label }: { count?: number; lines?: number; label?: string }) {
  return (
    <SkeletonGroup label={label} className="skeleton-cards">
      {Array.from({ length: count }, (_, index) => (
        <SkeletonCard key={index} lines={lines} />
      ))}
    </SkeletonGroup>
  );
}

/** A table: a heading row and `rows` rows of `columns` cells. */
export function SkeletonTable({ rows = 5, columns = 4, label }: { rows?: number; columns?: number; label?: string }) {
  const row = (index: number, head: boolean) => (
    <div key={index} className={classes('skeleton-table-row', head && 'skeleton-table-head')} style={{ gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))` }}>
      {Array.from({ length: columns }, (_, column) => (
        <Skeleton key={column} width={head ? '50%' : CELL_WIDTHS[(index + column) % CELL_WIDTHS.length]} />
      ))}
    </div>
  );

  return (
    <SkeletonGroup label={label} className="skeleton-table">
      {row(-1, true)}
      {Array.from({ length: rows }, (_, index) => row(index, false))}
    </SkeletonGroup>
  );
}

/** A settings form: `fields` labelled inputs and a button. */
export function SkeletonForm({ fields = 3, label }: { fields?: number; label?: string }) {
  return (
    <SkeletonGroup label={label} className="skeleton-form">
      {Array.from({ length: fields }, (_, index) => (
        <div key={index} className="skeleton-field">
          <Skeleton width={index % 2 === 0 ? 120 : 90} />
          <Skeleton width="100%" height={32} />
        </div>
      ))}
      <Skeleton width={96} height={32} />
    </SkeletonGroup>
  );
}
