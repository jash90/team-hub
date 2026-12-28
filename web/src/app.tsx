import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';

import { api, errorMessage, onCompanyAsked, onOrgChanged, onSessionEnded, type CompanyAsked } from './api.ts';
import type { Bootstrap } from './bindings/Bootstrap.ts';
import type { Notification } from './bindings/Notification.ts';
import type { ProjectSummary } from './bindings/ProjectSummary.ts';
import type { QuickHit } from './bindings/QuickHit.ts';
import { Icon, type IconName } from './components/icon.tsx';
import { NoSuchProject, useCurrentProjects } from './components/no-projects.tsx';
import { OrgFrozenNotice } from './components/org-deletion.tsx';
import { ProjectExamples } from './components/project-examples.tsx';
import { ReloadNotice, StaleNotice, type Stale } from './components/reload-notices.tsx';
import { Avatar, Button, Drawer, Empty, ErrorNote, Menu, Popover, SkeletonPage, SkeletonRows, Toaster, attempt, toast } from './components/ui.tsx';
import { useEscape } from './components/ui/use-escape.ts';
import { changeSession } from './drafts.ts';
import { currentLanguage, setLanguage, t, timeAgo } from './i18n/index.ts';
import { translateServer } from './i18n/server.ts';
import { whenIdle } from './lazy.tsx';
import { loadModules, useModules, type NavEntry, type WebModule } from './modules.ts';
import { usePhone } from './phone.ts';
import { Link, matchRoute, navigate, setParam, usePath, useSearchParams, type Params } from './router.tsx';
import { ISSUES_PACE, ProjectProvider, SessionProvider, failsQuietly, loadBootstrap, startLive, stopLive, switchOrg, useLive, useLivePace, useProjectData, useRemote, useSession, useStored } from './session.tsx';
import { useClaimedProject } from './shell.ts';
import { ForgotView, InviteView, JoinView, LoginView, RegisterView, SetupView } from './views/auth.tsx';
import { ConfirmView, LobbyView } from './views/lobby.tsx';
import { AppFrameSkeleton } from './views/placeholders.tsx';
import {
  BacklogView,
  BoardView,
  ConnectAppView,
  CreateIssueDialog,
  DashboardView,
  EpicsView,
  IssueView,
  PairView,
  ProjectSettingsView,
  ProjectsView,
  ReleasesView,
  RunnersView,
  ScheduleView,
  SearchView,
  SettingsView,
  preloadViews,
} from './views/lazy.ts';
import { CompanyOnlyView, SsoFinishView, SsoView, toCompanySignIn, wantedPage } from './views/sso.tsx';

export function App() {
  const path = usePath();
  const [boot, setBoot] = useState<Bootstrap | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [stale, setStale] = useState<Stale | null>(null);
  const [company, setCompany] = useState<CompanyAsked | null>(null);
  // Which of the bootstraps asked for, numbered in turn, is on screen.
  const asked = useRef(0);
  const shown = useRef(0);
  const load = useCallback(async (stay: boolean) => {
    const mine = ++asked.current;
    // The code of the page in the address is fetched next to the bootstrap, not after it.
    const view = preloadCurrentView();
    const next = await loadBootstrap(stay);

    // The session is over or somebody else's: the page stays as it is, under a notice.
    if (!next) {
      return;
    }

    if (next.user) {
      // The shell is shown once what it paints first is here: the screens of the modules
      // that are switched on (fetched side by side) and the page in the address. This is
      // also how a module switched on later gets its screens without a reload.
      const [failed] = await Promise.all([loadModules(next), view]);

      if (failed.length > 0) {
        toast(t('Some screens could not be loaded. Reload to try again.'), 'error');
      }
    }

    // An older answer that arrives late does not replace a newer one.
    if (mine > shown.current) {
      shown.current = mine;
      setBoot(next);
      setStale(null);
    }
  }, []);
  // For the pages somebody signs in on, which another person's session may follow.
  const enter = useCallback(() => load(false), [load]);
  // For everything behind the sign-in: nothing takes away the page somebody works in.
  const refresh = useCallback(() => load(true), [load]);

  useEffect(() => {
    enter().catch((caught) => setError(errorMessage(caught)));
  }, [enter]);

  useEffect(() => {
    onOrgChanged(() => setStale('org'));
    onSessionEnded(() => setStale('session'));
    onCompanyAsked(setCompany);

    return () => {
      onCompanyAsked(null);
      onOrgChanged(null);
      onSessionEnded(null);
    };
  }, []);

  // The bootstrap lists the projects and what is switched off in each, and names the
  // organization. When somebody else changes a project, renames the organization or asks to delete
  // it (or takes that back), or the administrator suspends or restores it or one of its people, this
  // browser asks again instead of waiting for its next reload.
  const again = useRef<number | undefined>(undefined);
  const refreshByItself = () => void refresh().catch(failsQuietly);

  useLive((event) => {
    if (event.kind.startsWith('project.') || event.kind === 'instance.modules' || event.kind === 'org.renamed' || event.kind === 'org.deletion' || event.kind === 'org.suspension' || event.kind === 'member.suspension') {
      window.clearTimeout(again.current);
      again.current = window.setTimeout(refreshByItself, 300);
    }
  }, refreshByItself);

  useEffect(() => () => window.clearTimeout(again.current), []);

  useEffect(() => {
    if (boot?.user) {
      startLive();

      return stopLive;
    }

    return undefined;
  }, [boot?.user?.id]);

  // The front page's "Sign in" leads to /login: an address where the sign-in form shows,
  // and no page of the application; /register is the same for the form that creates an
  // account. Whoever is signed in on either belongs on the start page, or on the page they wanted
  // when they left to sign in at their company.
  useLayoutEffect(() => {
    const at = window.location.pathname;

    if ((boot?.user || boot?.lobby) && at !== '/sso/finish') {
      const target = wantedPage() ?? '/';

      if (at === '/login' || at === '/register' || (at === '/' && target !== '/')) {
        navigate(target, { replace: true });
      }
    }
  }, [boot?.user?.id, boot?.lobby?.user.id]);

  // Where no organization has its own sign-in, its page is no page either, and nobody is left on it.
  useLayoutEffect(() => {
    if (boot && !boot.sso && path === '/sso') {
      navigate(boot.user || boot.lobby ? '/' : '/login', { replace: true });
    }
  }, [boot, path]);

  if (error) {
    return (
      <div className="center-screen">
        <div className="form">
          <ErrorNote message={error} />
          <Button variant="primary" onClick={() => window.location.reload()}>
            {t('Reload')}
          </Button>
        </div>
      </div>
    );
  }

  if (!boot) {
    return <AppFrameSkeleton />;
  }

  if (boot.setupRequired) {
    return (
      <>
        <SetupView onDone={enter} tokenRequired={boot.setupTokenRequired} landingShown={boot.landingShown} />
        <Toaster />
      </>
    );
  }

  // A right password that does not let them into the organization they are on their way to.
  if (company) {
    return (
      <>
        <StaleNotice why={stale} />
        <CompanyOnlyView
          asked={company}
          signedIn={boot.user ? 'organization' : boot.lobby ? 'account' : null}
          onBack={() => {
            setCompany(null);

            // An invitation may be used up by now, and a link to that organization would lead here again.
            if (path === '/invite' || new URLSearchParams(window.location.search).has('org')) {
              navigate('/', { replace: true });
            }
          }}
          onOwnAccount={async () => {
            // The page stays, with the session: an invitation or a link to join opened there is theirs to answer now.
            await enter();
            setCompany(null);
          }}
        />
        <Toaster />
      </>
    );
  }

  if (path === '/invite') {
    return (
      <>
        <StaleNotice why={stale} />
        <InviteView signedIn={boot.user ?? boot.lobby?.user ?? null} onSignedIn={enter} />
        <Toaster />
      </>
    );
  }

  // A link to ask to join an organization: whoever opens it signs in on the page itself, or
  // creates an account there that asks with it. An account in no organization yet asks with it too.
  if (path === '/join') {
    return (
      <>
        <StaleNotice why={stale} />
        <JoinView signedIn={boot.user ?? boot.lobby?.user ?? null} registrationOpen={boot.registrationOpen} onSignedIn={enter} />
        <Toaster />
      </>
    );
  }

  // Asking for a new password: linked from the sign-in page and from mail, whoever is signed in.
  if (path === '/forgot') {
    return (
      <>
        <StaleNotice why={stale} />
        <ForgotView mailReady={boot.mailReady} />
        <Toaster />
      </>
    );
  }

  // Signing in through one's organization, whoever is signed in: each organization is gone into on its own that way.
  if (path === '/sso/finish' || (path === '/sso' && boot.sso)) {
    return (
      <>
        <StaleNotice why={stale} />
        {path === '/sso' ? <SsoView /> : <SsoFinishView />}
        <Toaster />
      </>
    );
  }

  // The link mailed to confirm an address works whoever is signed in, or nobody.
  if (path === '/confirm') {
    return (
      <>
        <StaleNotice why={stale} />
        <ConfirmView signedIn={boot.user ?? boot.lobby?.user ?? null} onSignedIn={enter} />
        <Toaster />
      </>
    );
  }

  // Signed in, in no organization: to an account that has none yet (TEAM-64), or to one's own alone while a password
  // opens none of them (TEAM-220). The way into one, the account itself, and nothing else.
  if (boot.lobby) {
    const { companyOnly, user } = boot.lobby;

    return (
      <>
        <LobbyView lobby={boot.lobby} onChange={enter} onCompany={() => setCompany({ email: user.email, organizations: companyOnly, password: '' })} />
        <Toaster />
      </>
    );
  }

  if (!boot.user) {
    return (
      <>
        {/* The sign-up page says so itself when the instance takes no new accounts. */}
        {path === '/register' ? <RegisterView open={boot.registrationOpen} onDone={enter} /> : <LoginView onDone={enter} registrationOpen={boot.registrationOpen} onCompany={boot.sso ? toCompanySignIn : undefined} />}
        <Toaster />
      </>
    );
  }

  return (
    <SessionProvider boot={boot} refresh={refresh}>
      <StaleNotice why={stale} />
      <OrgFrozenNotice />
      <ReloadNotice />
      <Shell />
      <Toaster />
    </SessionProvider>
  );
}

type Route = { pattern: string; render: (params: Params) => ReactNode };

function ProjectScope({ projectKey, placeholder = <SkeletonPage />, children }: { projectKey: string; placeholder?: ReactNode; children: ReactNode }) {
  const { boot } = useSession();
  const remote = useProjectData(projectKey);
  const listed = boot.projects.some((project) => project.key === projectKey);
  const seen = useRef<string | null>(null);

  useEffect(() => {
    if (listed) {
      seen.current = projectKey;
    }
  }, [listed, projectKey]);

  // One that was there and is not any more has been deleted while somebody looked at it.
  if (!listed && (remote.error || seen.current === projectKey)) {
    return <NoSuchProject projectKey={projectKey} />;
  }

  if (remote.error && !remote.data) {
    return <ErrorNote message={remote.error} />;
  }

  // The page's own skeleton, the one its code stood behind: the page keeps one shape until its data is here.
  if (!remote.data) {
    return placeholder;
  }

  return (
    <ProjectProvider project={remote.data} reload={remote.reload}>
      <ProjectExamples key={remote.data.id} />
      {children}
    </ProjectProvider>
  );
}

const inProject = (view: ReactNode, placeholder: ReactNode) => (found: Params) => (
  <ProjectScope projectKey={found.key.toUpperCase()} placeholder={placeholder}>
    {view}
  </ProjectScope>
);

/** The pages of the tracker itself, each with the view whose code it needs. */
const CORE: (Route & { view: { preload: () => Promise<void> } })[] = [
  { pattern: '/', view: DashboardView, render: () => <DashboardView /> },
  { pattern: '/projects', view: ProjectsView, render: () => <ProjectsView /> },
  { pattern: '/search', view: SearchView, render: () => <SearchView /> },
  { pattern: '/issue/:key', view: IssueView, render: (found) => <IssueView issueKey={found.key.toUpperCase()} mode="page" /> },
  { pattern: '/runners', view: RunnersView, render: () => <RunnersView /> },
  // Where the desktop app sends its person to say yes to it: docs/desktop-pairing.md.
  { pattern: '/desktop/pair', view: PairView, render: () => <PairView /> },
  // Where /oauth/authorize sends a person to say yes to an app such as ChatGPT: docs/oauth.md.
  { pattern: '/connect/app', view: ConnectAppView, render: () => <ConnectAppView /> },
  { pattern: '/settings/:tab?', view: SettingsView, render: (found) => <SettingsView tab={found.tab} /> },
  { pattern: '/p/:key/board', view: BoardView, render: inProject(<BoardView />, BoardView.fallback) },
  { pattern: '/p/:key/backlog', view: BacklogView, render: inProject(<BacklogView />, BacklogView.fallback) },
  { pattern: '/p/:key/epics', view: EpicsView, render: inProject(<EpicsView />, EpicsView.fallback) },
  { pattern: '/p/:key/issues', view: SearchView, render: inProject(<SearchView scoped />, SearchView.fallback) },
  { pattern: '/p/:key/releases', view: ReleasesView, render: inProject(<ReleasesView />, ReleasesView.fallback) },
  { pattern: '/p/:key/schedule', view: ScheduleView, render: inProject(<ScheduleView />, ScheduleView.fallback) },
  { pattern: '/p/:key/settings/:tab?', view: ProjectSettingsView, render: (found) => <ProjectScope projectKey={found.key.toUpperCase()} placeholder={ProjectSettingsView.fallback}><ProjectSettingsView tab={found.tab} /></ProjectScope> },
];

/** Fetches the code of the page in the address (and of the issue open over it), so the first paint has it. */
function preloadCurrentView(): Promise<unknown> {
  const wanted = [CORE.find((route) => matchRoute(route.pattern, window.location.pathname))?.view];

  if (new URLSearchParams(window.location.search).has('issue')) {
    wanted.push(IssueView);
  }

  // A view that cannot be fetched says so itself when it is shown.
  return Promise.all(wanted.map((view) => view?.preload().catch(() => undefined)));
}

function projectKeyOf(path: string): string | null {
  const inProject = matchRoute('/p/:key/*', path) ?? matchRoute('/p/:key', path);

  if (inProject) {
    return inProject.key.toUpperCase();
  }

  const issue = matchRoute('/issue/:key', path);

  return issue ? issue.key.split('-')[0].toUpperCase() : null;
}

function NavLink({ entry, path }: { entry: NavEntry; path: string }) {
  const active = entry.path === '/' ? path === '/' : path === entry.path || path.startsWith(`${entry.path}/`);

  return (
    <Link href={entry.path} className={active ? 'nav-link nav-active' : 'nav-link'}>
      <Icon name={entry.icon} />
      <span>{entry.label()}</span>
    </Link>
  );
}

function pagesOf(key: string, modules: WebModule[]): NavEntry[] {
  return [
    { id: 'board', label: () => t('Board'), icon: 'board', path: `/p/${key}/board` },
    { id: 'backlog', label: () => t('Backlog'), icon: 'list', path: `/p/${key}/backlog` },
    { id: 'epics', label: () => t('Epics'), icon: 'flag', path: `/p/${key}/epics` },
    { id: 'issues', label: () => t('Issues'), icon: 'filter', path: `/p/${key}/issues` },
    { id: 'releases', label: () => t('Releases'), icon: 'rocket', path: `/p/${key}/releases` },
    { id: 'schedule', label: () => t('Schedule'), icon: 'clock', path: `/p/${key}/schedule` },
    ...modules.flatMap((module) => module.projectNav?.(key) ?? []),
    { id: 'settings', label: () => t('Project settings'), icon: 'settings', path: `/p/${key}/settings` },
  ];
}

/** Over the pages of an archived project, which the sidebar does not lead to. */
function ArchivedBar({ project, pages }: { project: ProjectSummary; pages: NavEntry[] }) {
  return (
    <div className="note archived-bar" role="status">
      <Icon name="folder" />
      <strong>{t('{name} is archived', { name: project.name })}</strong>
      {pages.map((page) => (
        <Link key={page.id} href={page.path}>
          {page.label()}
        </Link>
      ))}
      <span className="filter-spacer" />
      <Link href="/projects">{t('All projects')}</Link>
    </div>
  );
}

function Shell() {
  const { boot, user } = useSession();
  const phone = usePhone();
  const [theme, switchTheme] = useTheme();
  const modules = useModules();
  const path = usePath();
  const params = useSearchParams();
  // A link from outside (a mail, an agent) names the organization of what it leads to.
  const linkedOrg = useLinkedOrg(params.get('org'));
  const openKey = linkedOrg === 'here' ? params.get('issue') : null;
  const [creating, setCreating] = useState(false);
  const [lastProject, setLastProject] = useStored<string | null>('last-project', null);
  const [collapsed, setCollapsed] = useStored('nav-collapsed', false);
  // On a phone the navigation slides in over the page from a button in the top bar (styles.css,
  // "phones"); on a wider screen it is always there and this stays false.
  const [navOpen, setNavOpen] = useState(false);
  // The address names the project, or else the page on screen may (see `shell.ts`).
  const claimedProject = useClaimedProject();
  const pathProject = projectKeyOf(path) ?? claimedProject;
  // The sidebar has the projects people work in. An archived one is read under a bar of its own.
  const current = useCurrentProjects();
  const project = current.find((candidate) => candidate.key === pathProject) ?? current.find((candidate) => candidate.key === lastProject) ?? current[0];
  const projectModules = useModules(project?.key);
  const archived = boot.projects.find((candidate) => candidate.archived && candidate.key === pathProject);
  const archivedModules = useModules(archived?.key);

  useEffect(() => {
    if (pathProject && pathProject !== lastProject && boot.projects.some((candidate) => candidate.key === pathProject && !candidate.archived)) {
      setLastProject(pathProject);
    }
  }, [pathProject, lastProject, boot.projects, setLastProject]);

  useEffect(() => {
    const handle = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement;
      const typing = target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName);

      if (typing || event.metaKey || event.ctrlKey || event.altKey) {
        return;
      }

      // On a phone's width the navigation may be open over the page: the shortcuts close it first,
      // so the dialog is not drawn under it and the search is not inert.
      if (event.key === 'c') {
        event.preventDefault();
        setNavOpen(false);
        setCreating(true);
      } else if (event.key === '/') {
        event.preventDefault();
        setNavOpen(false);
        window.requestAnimationFrame(() => document.querySelector<HTMLInputElement>('#quick-search')?.focus());
      }
    };

    window.addEventListener('keydown', handle);

    return () => window.removeEventListener('keydown', handle);
  }, []);

  // A page opened from the navigation closes it. Escape, the backdrop and the close button close it
  // too, and give the focus back to the button that opened it.
  useEffect(() => setNavOpen(false), [path]);

  const returnFocus = useRef(false);
  const closeNav = useCallback(() => {
    returnFocus.current = true;
    setNavOpen(false);
  }, []);

  useEscape(closeNav, navOpen);

  // A window widened past a phone's width shows the navigation beside the page again; one left
  // open would keep the page inert under a backdrop that is no longer drawn.
  useEffect(() => {
    if (!phone) {
      setNavOpen(false);
    }
  }, [phone]);

  // After the render: the page under the open navigation is inert, and an inert button takes no focus.
  useEffect(() => {
    if (navOpen) {
      document.querySelector<HTMLElement>('#sidebar .nav-close')?.focus();
    } else if (returnFocus.current) {
      returnFocus.current = false;
      document.getElementById('nav-open')?.focus();
    }
  }, [navOpen]);

  // The first page is on screen; the code of the others is fetched while nothing else happens.
  useEffect(() => whenIdle(preloadViews), []);

  const routes = useMemo<Route[]>(() => {
    // A module switched off in a project has no pages there.
    const offIn = (key: string, id: string) => boot.projects.find((candidate) => candidate.key === key)?.disabledModules.includes(id) ?? false;
    const fromModules = modules.flatMap((module) =>
      (module.routes ?? []).map((route) => ({
        pattern: route.pattern,
        render: (found: Params) => {
          if (!route.pattern.startsWith('/p/:key/')) {
            return route.render(found);
          }

          return offIn(found.key.toUpperCase(), module.id) ? null : <ProjectScope projectKey={found.key.toUpperCase()}>{route.render(found)}</ProjectScope>;
        },
      })),
    );

    return [...CORE, ...fromModules];
  }, [modules, boot.projects]);

  let view: ReactNode = null;

  for (const route of linkedOrg === 'here' ? routes : []) {
    const found = matchRoute(route.pattern, path);

    if (found) {
      view = route.render(found);
      break;
    }
  }

  const bareProject = matchRoute('/p/:key', path);

  useEffect(() => {
    if (bareProject) {
      navigate(`/p/${bareProject.key}/board`, { replace: true });
    }
  }, [bareProject?.key]);

  const mainNav: NavEntry[] = [
    { id: 'home', label: () => t('My work'), icon: 'home', path: '/' },
    { id: 'projects', label: () => t('Projects'), icon: 'folder', path: '/projects' },
    { id: 'search', label: () => t('Search'), icon: 'search', path: '/search' },
    ...modules.flatMap((module) => module.globalNav?.() ?? []),
  ];
  const projectNav = project ? pagesOf(project.key, projectModules) : [];

  return (
    <div className={collapsed ? 'shell shell-collapsed' : 'shell'}>
      <aside
        id="sidebar"
        className={navOpen ? 'sidebar sidebar-open' : 'sidebar'}
        onClick={(event) => {
          // A link to the page already on screen changes no path; it closes the navigation all the same.
          if ((event.target as HTMLElement).closest('a')) {
            setNavOpen(false);
          }
        }}
      >
        <div className="brand">
          <Link href="/" className="brand-mark" aria-label="TeamHub">
            <svg viewBox="0 0 32 32" width="26" height="26">
              <rect width="32" height="32" rx="8" fill="var(--accent)" />
              <path d="M9 16.5l4.5 4.5L23 11" fill="none" stroke="#fff" strokeWidth="3.2" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </Link>
          <span className="brand-name">TeamHub</span>
          <Button variant="ghost" icon="menu" className="nav-collapse" onClick={() => setCollapsed(!collapsed)} aria-label={t('Toggle navigation')} />
          <Button variant="ghost" icon="x" className="nav-close" onClick={closeNav} aria-label={t('Close navigation')} />
        </div>
        <OrgSwitcher />
        <nav className="nav">
          {mainNav.map((entry) => (
            <NavLink key={entry.id} entry={entry} path={path} />
          ))}
        </nav>
        {!project && (
          <div className="nav-empty">
            <p className="muted">{boot.projects.length > 0 ? t('Every project is archived') : t('No projects yet')}</p>
            <Link href="/projects?new=1">{t('New project')}</Link>
          </div>
        )}
        {project && (
          <>
            <div className="nav-project">
              <span className="project-badge">{project.key}</span>
              <select className="project-select" value={project.key} aria-label={t('Project')} onChange={(event) => navigate(`/p/${event.target.value}/board`)}>
                {current.map((candidate) => (
                  <option key={candidate.key} value={candidate.key}>
                    {candidate.name}
                  </option>
                ))}
              </select>
            </div>
            <nav className="nav">
              {projectNav.map((entry) => (
                <NavLink key={entry.id} entry={entry} path={path} />
              ))}
            </nav>
          </>
        )}
        <div className="nav-foot">
          <NavLink entry={{ id: 'runners', label: () => t('Runners'), icon: 'layers', path: '/runners' }} path={path} />
          <NavLink entry={{ id: 'settings', label: () => t('Settings'), icon: 'puzzle', path: '/settings' }} path={path} />
        </div>
      </aside>
      {navOpen && <div className="nav-backdrop" onClick={closeNav} />}
      <div className="main" inert={navOpen}>
        <header className="topbar">
          <Button id="nav-open" variant="ghost" icon="menu" className="nav-open" onClick={() => setNavOpen(true)} aria-label={t('Open navigation')} aria-expanded={navOpen} aria-controls="sidebar" />
          <QuickSearch />
          <Button variant="primary" icon="plus" className="topbar-create" onClick={() => setCreating(true)} title={t('Create issue (c)')}>
            {t('Create')}
          </Button>
          <Notifications />
          <Button variant="ghost" icon={theme === 'dark' ? 'sun' : 'moon'} className="topbar-theme" onClick={switchTheme} aria-label={t('Switch theme')} title={t('Switch theme')} />
          <Menu
            label={user.name}
            items={[
              { label: t('Profile and tokens'), icon: 'user', onSelect: () => navigate('/settings/profile') },
              ...(phone ? [{ label: t('Switch theme'), icon: 'moon' as const, onSelect: switchTheme }] : []),
              { label: currentLanguage() === 'pl' ? 'English' : 'Polski', icon: 'globe', onSelect: () => setLanguage(currentLanguage() === 'pl' ? 'en' : 'pl') },
              { label: t('Sign out'), icon: 'logout', onSelect: () => void changeSession(() => api.post('/api/logout')).then((gone) => gone && window.location.assign('/')) },
            ]}
          >
            <Avatar user={boot.users.find((candidate) => candidate.id === user.id)} size={28} />
          </Menu>
        </header>
        {archived && <ArchivedBar project={archived} pages={pagesOf(archived.key, archivedModules)} />}
        <main className="content">{linkedOrg === 'switching' ? <SkeletonPage /> : (view ?? <Empty icon="search" title={t('Page not found')} />)}</main>
      </div>
      {openKey && (
        <Drawer onClose={() => setParam('issue', null)} label={openKey}>
          <IssueView issueKey={openKey.toUpperCase()} mode="drawer" />
        </Drawer>
      )}
      {creating && <CreateIssueDialog projectKey={project?.key ?? null} onClose={() => setCreating(false)} />}
    </div>
  );
}

/**
 * What to do with the organization a link names (`?org=N`, see `orgs::issue_path` on the server).
 * Issue keys are unique only within an organization, so a page of another one is never shown in
 * this one: the session switches to it when the person is an active member of it ('switching'),
 * and otherwise the page is not found ('elsewhere'), saying nothing of what is there. A link to the
 * organization the tab shows already just loses the parameter ('here').
 */
function useLinkedOrg(param: string | null): 'here' | 'switching' | 'elsewhere' {
  const { boot } = useSession();
  const wanted = param === null ? null : Number(param);
  const current = boot.org?.id ?? null;
  const known = wanted !== null && boot.orgs.some((org) => org.id === wanted);
  const [failed, setFailed] = useState(false);
  const started = useRef(false);

  useEffect(() => {
    if (wanted === null) {
      // The same link may be followed again, once the text that kept the person here is sent.
      started.current = false;
      setFailed(false);

      return;
    }

    if (wanted === current) {
      setParam('org', null, { replace: true });
    } else if (known && !started.current) {
      started.current = true;
      const search = new URLSearchParams(window.location.search);
      search.delete('org');
      const rest = search.toString();

      switchOrg(wanted, window.location.pathname + (rest ? `?${rest}` : '')).then((gone) => gone || setFailed(true), () => setFailed(true));
    }
  }, [wanted, current, known]);

  if (wanted === null || wanted === current) {
    return 'here';
  }

  return known && !failed ? 'switching' : 'elsewhere';
}

/** The organizations the person can act in, for one who has more than one. */
function OrgSwitcher() {
  const { boot } = useSession();
  const [busy, setBusy] = useState(false);

  if (boot.orgs.length < 2 || !boot.org) {
    return null;
  }

  return (
    <div className="nav-org">
      <Icon name="users" />
      <select
        className="org-select"
        value={boot.org.id}
        disabled={busy}
        aria-label={t('Organization')}
        onChange={(event) => {
          setBusy(true);
          void attempt(() => switchOrg(Number(event.target.value))).finally(() => setBusy(false));
        }}
      >
        {boot.orgs.map((org) => (
          <option key={org.id} value={org.id}>
            {org.deleteAfter ? t('{name} (to be deleted)', { name: org.name }) : org.suspended ? t('{name} (suspended)', { name: org.name }) : org.name}
          </option>
        ))}
      </select>
    </div>
  );
}

function useTheme(): [string, () => void] {
  const [theme, setTheme] = useState(() => document.documentElement.dataset.theme ?? (window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'));

  function switchTheme(): void {
    const next = theme === 'dark' ? 'light' : 'dark';
    document.documentElement.dataset.theme = next;
    setTheme(next);

    try {
      window.localStorage.setItem('team-hub:theme', next);
    } catch {
      // The theme still applies to this page view.
    }
  }

  return [theme, switchTheme];
}

const HIT_ICONS: Record<string, IconName> = { issue: 'check', page: 'page', pr: 'pullRequest' };

function QuickSearch() {
  const [text, setText] = useState('');
  const [hits, setHits] = useState<QuickHit[]>([]);
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  const [cursor, setCursor] = useState(0);

  useEffect(() => {
    if (!text.trim()) {
      setHits([]);

      return undefined;
    }

    const timer = window.setTimeout(() => {
      api
        .get<QuickHit[]>(`/api/quick?q=${encodeURIComponent(text)}`)
        .then((found) => {
          setHits(found);
          setCursor(0);
        })
        .catch(() => setHits([]));
    }, 150);

    return () => window.clearTimeout(timer);
  }, [text]);

  function go(hit: QuickHit | undefined): void {
    if (hit) {
      if (hit.kind === 'issue') {
        setParam('issue', hit.id);
      } else {
        navigate(hit.url);
      }
    } else if (text.trim()) {
      navigate(`/search?q=${encodeURIComponent(text.trim())}`);
    }

    setText('');
    setAnchor(null);
    // The page is what they want to see now: the keyboard goes, and on a phone the bar comes back.
    document.getElementById('quick-search')?.blur();
  }

  return (
    <div className="quick">
      <Icon name="search" className="quick-icon" />
      <input
        id="quick-search"
        className="input quick-input"
        placeholder={t('Search issues, pages… ( / )')}
        value={text}
        onFocus={(event) => setAnchor(event.currentTarget)}
        onChange={(event) => {
          setText(event.target.value);
          setAnchor(event.currentTarget);
        }}
        onKeyDown={(event) => {
          if (event.key === 'ArrowDown') {
            event.preventDefault();
            setCursor((current) => Math.min(current + 1, hits.length - 1));
          } else if (event.key === 'ArrowUp') {
            event.preventDefault();
            setCursor((current) => Math.max(current - 1, -1));
          } else if (event.key === 'Enter') {
            go(hits[cursor]);
          } else if (event.key === 'Escape') {
            event.currentTarget.blur();
            setAnchor(null);
          }
        }}
      />
      {anchor && text.trim() && (
        <Popover anchor={anchor} onClose={() => setAnchor(null)} width={Math.max(anchor.offsetWidth, 420)}>
          <div className="menu">
            {hits.map((hit, index) => (
              <button key={`${hit.kind}:${hit.id}`} type="button" className={index === cursor ? 'menu-item quick-hit menu-cursor' : 'menu-item quick-hit'} onMouseEnter={() => setCursor(index)} onClick={() => go(hit)}>
                <Icon name={HIT_ICONS[hit.kind] ?? 'page'} />
                <span className="quick-hit-title">{hit.title}</span>
                <span className="muted">{hit.subtitle}</span>
              </button>
            ))}
            <button type="button" className="menu-item quick-hit" onClick={() => go(undefined)}>
              <Icon name="search" />
              <span className="quick-hit-title">{t('Search all issues for “{text}”', { text: text.trim() })}</span>
            </button>
          </div>
        </Popover>
      )}
    </div>
  );
}

function Notifications() {
  const { boot, refresh, user } = useSession();
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  const [unread, setUnread] = useState(boot.unreadNotifications);
  const list = useRemote(() => (anchor ? api.get<Notification[]>('/api/notifications') : Promise.resolve([])), [anchor !== null]);

  // Each bootstrap counts them anew, also when it comes to what an earlier one did.
  useEffect(() => setUnread(boot.unreadNotifications), [boot]);

  // Anything somebody else did to an issue may have produced a notification for me, and so may a
  // request to join the organization, for its owners.
  useLivePace(
    (event) => (event.issueId !== null || event.kind === 'org.join_requests') && event.actorId !== user.id,
    () => void api.get<number>('/api/notifications/unread').then(setUnread),
    ISSUES_PACE,
  );

  async function markAll(): Promise<void> {
    await attempt(() => api.post('/api/notifications/read', {}));
    setUnread(0);
    await list.reload();
    await refresh();
  }

  return (
    <>
      <button type="button" className="button button-ghost button-md button-icon bell" aria-label={t('Notifications')} title={t('Notifications')} onClick={(event) => setAnchor(anchor ? null : event.currentTarget)}>
        <Icon name="bell" />
        {unread > 0 && <span className="bell-count">{unread > 99 ? '99+' : unread}</span>}
      </button>
      {anchor && (
        <Popover anchor={anchor} onClose={() => setAnchor(null)} align="end" width={400}>
          <div className="notifications">
            <header>
              <strong>{t('Notifications')}</strong>
              <Button size="sm" variant="ghost" disabled={unread === 0} onClick={() => void markAll()}>
                {t('Mark all read')}
              </Button>
            </header>
            {!list.data && !list.error && <SkeletonRows rows={3} />}
            {list.error && !list.data && <ErrorNote message={list.error} />}
            {list.data?.length === 0 && <Empty icon="bell" title={t('Nothing new')} />}
            {list.data?.map((item) => (
              <button
                key={item.id}
                type="button"
                className={item.readAt ? 'notification' : 'notification notification-unread'}
                onClick={() => {
                  setAnchor(null);
                  void api.post('/api/notifications/read', { id: item.id }).then(() => setUnread((count) => Math.max(0, count - (item.readAt ? 0 : 1))));

                  if (item.kind === 'automation' && item.issueKey) {
                    // A rule that switched itself off is put right among its project's rules, not in the issue it stopped at.
                    navigate(`/p/${item.issueKey.split('-')[0]}/settings/automation`);
                  } else if (item.issueKey) {
                    setParam('issue', item.issueKey);
                  } else if (item.kind === 'join_request') {
                    // Somebody asks to join: the requests are answered on the organization's page.
                    navigate('/settings/organization');
                  } else if (item.kind === 'join_answer' || item.kind === 'github_link') {
                    navigate('/settings/profile');
                  } else if (item.kind === 'personal_key') {
                    navigate('/settings/keys');
                  }
                }}
              >
                <span>{translateServer(item.text)}</span>
                <span className="muted">{timeAgo(item.createdAt)}</span>
              </button>
            ))}
          </div>
        </Popover>
      )}
    </>
  );
}
