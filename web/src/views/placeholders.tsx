// The skeletons that stand in for a whole page, in the page's own shape. A route shows the same
// one while its code arrives (`lazyView`), while its project loads (`ProjectScope`) and while the
// view fetches its first data, so the page keeps one shape until the content replaces it.

import { Skeleton, SkeletonBoard, SkeletonCards, SkeletonDetail, SkeletonForm, SkeletonPage, SkeletonRows } from '../components/ui.tsx';

/** The board: the heading bar over columns of cards. */
export function BoardPlaceholder({ columns }: { columns?: number }) {
  return (
    <SkeletonPage className="view-board">
      <SkeletonBoard columns={columns} />
    </SkeletonPage>
  );
}

/** An issue, on its page or in the drawer: a title and text with the fields at the side. */
export function IssuePlaceholder() {
  return (
    <div className="issue-frame">
      <SkeletonDetail fields={6} />
    </div>
  );
}

/** A panel of the dashboard: its heading over `rows` issue lines. */
function PanelPlaceholder({ rows }: { rows: number }) {
  return (
    <section className="panel">
      <header className="panel-head">
        <Skeleton width={120} height={14} />
      </header>
      <SkeletonRows rows={rows} />
    </section>
  );
}

/** The dashboard: the heading bar, the sprint cards, the work lists and the activity at the side. */
export function DashboardPlaceholder() {
  return (
    <SkeletonPage>
      <SkeletonCards count={2} lines={1} />
      <div className="dashboard-grid">
        <div className="dashboard-main">
          <PanelPlaceholder rows={3} />
          <PanelPlaceholder rows={5} />
        </div>
        <div className="dashboard-side">
          <PanelPlaceholder rows={4} />
        </div>
      </div>
    </SkeletonPage>
  );
}

/** A settings page: the heading bar over a form. */
export function SettingsPlaceholder() {
  return (
    <SkeletonPage className="view-narrow">
      <SkeletonForm fields={4} />
    </SkeletonPage>
  );
}

export const BOARD_PLACEHOLDER = <BoardPlaceholder />;
export const ISSUE_PLACEHOLDER = <IssuePlaceholder />;
export const DASHBOARD_PLACEHOLDER = <DashboardPlaceholder />;
export const SETTINGS_PLACEHOLDER = <SettingsPlaceholder />;
