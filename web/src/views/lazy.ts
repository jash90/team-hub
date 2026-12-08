// The core views, each a chunk of its own: the browser fetches the code of a page when it
// is first shown (the page in the address right at the start, the rest when it is idle).
// The sign-in and set-up screens are small and stay with the shell.

import { lazyView } from '../lazy.tsx';
import { BOARD_PLACEHOLDER, DASHBOARD_PLACEHOLDER, ISSUE_PLACEHOLDER, SETTINGS_PLACEHOLDER } from './placeholders.tsx';

export const DashboardView = lazyView(() => import('./dashboard.tsx').then((loaded) => loaded.DashboardView), DASHBOARD_PLACEHOLDER);
export const ProjectsView = lazyView(() => import('./projects.tsx').then((loaded) => loaded.ProjectsView));
export const SearchView = lazyView(() => import('./search.tsx').then((loaded) => loaded.SearchView));
export const IssueView = lazyView(() => import('./issue.tsx').then((loaded) => loaded.IssueView), ISSUE_PLACEHOLDER);
export const SettingsView = lazyView(() => import('./settings.tsx').then((loaded) => loaded.SettingsView), SETTINGS_PLACEHOLDER);
export const BoardView = lazyView(() => import('./board.tsx').then((loaded) => loaded.BoardView), BOARD_PLACEHOLDER);
export const BacklogView = lazyView(() => import('./backlog.tsx').then((loaded) => loaded.BacklogView));
export const EpicsView = lazyView(() => import('./epics.tsx').then((loaded) => loaded.EpicsView));
export const ReleasesView = lazyView(() => import('./releases.tsx').then((loaded) => loaded.ReleasesView));
export const ScheduleView = lazyView(() => import('./schedule.tsx').then((loaded) => loaded.ScheduleView));
export const RunnersView = lazyView(() => import('./runners.tsx').then((loaded) => loaded.RunnersView));
export const PairView = lazyView(() => import('./pair.tsx').then((loaded) => loaded.PairView));
export const ConnectAppView = lazyView(() => import('./connect-app.tsx').then((loaded) => loaded.ConnectAppView));
export const ProjectSettingsView = lazyView(() => import('./project-settings.tsx').then((loaded) => loaded.ProjectSettingsView), SETTINGS_PLACEHOLDER);
// A dialog: nothing stands in for it while its code arrives.
export const CreateIssueDialog = lazyView(() => import('./create-issue.tsx').then((loaded) => loaded.CreateIssueDialog), null);

const ALL = [DashboardView, ProjectsView, SearchView, IssueView, SettingsView, BoardView, BacklogView, EpicsView, ReleasesView, ScheduleView, ProjectSettingsView, RunnersView, PairView, ConnectAppView, CreateIssueDialog];

/** Fetches the code of every core view that is not here yet. A view that fails says so when it is shown. */
export function preloadViews(): void {
  for (const view of ALL) {
    view.preload().catch(() => undefined);
  }
}
