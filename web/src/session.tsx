import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type DependencyList, type ReactNode } from 'react';

import { ApiError, ORG_CHANGED, api, errorMessage, passing, setCsrf, setShownOrg, standing, tellOrgChanged, tellSessionEnded } from './api.ts';
import type { Bootstrap } from './bindings/Bootstrap.ts';
import type { Project } from './bindings/Project.ts';
import type { User } from './bindings/User.ts';
import { changeSession } from './drafts.ts';
import { currentLanguage, t } from './i18n/index.ts';
import { setLegal } from './legal.ts';
import { onSite } from './links.ts';
import { createLive } from './live.ts';
import { paced, type Pace } from './pace.ts';

export type LiveEvent = {
  id: number;
  at: string;
  actorId: number | null;
  kind: string;
  projectId: number | null;
  issueId: number | null;
  payload: Record<string, unknown>;
};

type Session = {
  boot: Bootstrap;
  user: User;
  /** Loads the bootstrap again: after signing in, creating a project, switching a module. */
  refresh: () => Promise<void>;
  userById: (id: number | null | undefined) => User | undefined;
  moduleEnabled: (id: string) => boolean;
  /** Switched on for the instance, even if switched off for this organization: for the administrator's instance settings. */
  moduleOnInstance: (id: string) => boolean;
};

const SessionContext = createContext<Session | null>(null);

export function useSession(): Session {
  const session = useContext(SessionContext);

  if (!session) {
    throw new Error('useSession outside of a signed-in session');
  }

  return session;
}

const LANGUAGE_SENT = 'team-hub:language-sent';

/**
 * Tells the server the language this browser shows, once for each person and language: the
 * mail the server sends them is written in it.
 */
function sendLanguage(userId: number): void {
  const language = currentLanguage();
  const sent = `${userId}:${language}`;

  try {
    if (window.localStorage.getItem(LANGUAGE_SENT) === sent) {
      return;
    }
  } catch {
    // Without storage it would be sent on every load; once a session is enough then.
  }

  api
    .patch('/api/me/mail', { language })
    .then(() => {
      try {
        window.localStorage.setItem(LANGUAGE_SENT, sent);
      } catch {
        // Sent again next time; nothing else to do.
      }
    })
    .catch(() => undefined);
}

export function SessionProvider({ boot, refresh, children }: { boot: Bootstrap; refresh: () => Promise<void>; children: ReactNode }) {
  const session = useMemo<Session | null>(() => {
    if (!boot.user) {
      return null;
    }

    // Former members too, whom the organization's issues still name (TEAM-62).
    const users = new Map([...boot.users, ...(boot.formerUsers ?? [])].map((user) => [user.id, user]));
    // On for the instance and not switched off for this organization by its administrator.
    const enabled = new Set(boot.modules.filter((module) => module.enabled && !module.offInOrg).map((module) => module.id));
    const onInstance = new Set(boot.modules.filter((module) => module.enabled).map((module) => module.id));

    return {
      boot,
      user: boot.user,
      refresh,
      userById: (id) => (id === null || id === undefined ? undefined : users.get(id)),
      moduleEnabled: (id) => enabled.has(id),
      moduleOnInstance: (id) => onInstance.has(id),
    };
  }, [boot, refresh]);
  const userId = boot.user?.id;

  useEffect(() => {
    if (userId !== undefined) {
      sendLanguage(userId);
    }
  }, [userId]);

  return <SessionContext.Provider value={session}>{children}</SessionContext.Provider>;
}

/** The CSRF token of the session the page was loaded for, and whose session it is. */
let loadedCsrf: string | null = null;
let loadedUser: number | null = null;

/**
 * What the page starts from. With `stay` it is loaded again behind a page somebody works in, who may
 * have typed something: then nothing takes them off it (TEAM-195). When the session is over or
 * another person's, they are told, and the answer is `null`: the page keeps what it has. When they
 * have only signed in again, the page goes on with the new session's token.
 */
export async function loadBootstrap(stay = false): Promise<Bootstrap | null> {
  const boot = await api.get<Bootstrap>('/api/bootstrap');

  if (stay && loadedUser !== null) {
    if (boot.user?.id !== loadedUser) {
      if (!boot.user) {
        live.doubt();
      }

      tellSessionEnded();

      return null;
    }
  } else if (loadedCsrf !== null && boot.csrf !== null && boot.csrf !== loadedCsrf) {
    // The session got another token: it was moved to another organization, whose projects may
    // have the same keys as the one this page shows. The whole page, its live stream too, starts
    // again there.
    window.location.assign('/');
  }

  loadedCsrf = boot.csrf;
  loadedUser = boot.user?.id ?? null;
  setCsrf(boot.csrf);
  setShownOrg(boot.org?.id ?? null);
  setLegal(boot.legal);

  return { ...boot, formerUsers: boot.formerUsers?.map((user) => (user.deleted ? { ...user, name: t('Deleted account') } : user)) };
}

/**
 * Moves this browser's session to the organization `orgId`, of which the person is an active
 * member, and loads `to` there: the whole page, its live stream too, starts again in it. Other
 * tabs of this browser still showing the old one load again on their next request (`X-Org`).
 * `to` is a page of this site; one that would lead to another site (`//evil.example`, from a
 * crafted link) loads the start page. False when the person stays, for the sake of a text not sent yet.
 */
export async function switchOrg(orgId: number, to = '/'): Promise<boolean> {
  const gone = await changeSession(() => api.post('/api/session/org', { orgId }));

  if (gone) {
    window.location.replace(onSite(to, window.location.origin));
  }

  return gone;
}

// ---------- live changes ----------

const liveListeners = new Set<(event: LiveEvent) => void>();
const missedListeners = new Set<() => void>();
const reloadListeners = new Set<() => void>();

const live = createLive(
  {
    open: () => new EventSource('/api/stream'),
    standing,
    now: () => Date.now(),
    random: Math.random,
    later: (work, ms) => {
      const timer = window.setTimeout(work, ms);

      return () => window.clearTimeout(timer);
    },
  },
  {
    change: (data) => {
      try {
        const event = JSON.parse(data) as LiveEvent;

        for (const listener of liveListeners) {
          listener(event);
        }
      } catch {
        // A malformed event is skipped; the next one is independent of it.
      }
    },
    missed: () => missedListeners.forEach((listener) => listener()),
    reload: () => reloadListeners.forEach((listener) => listener()),
    refused: (why) => (why === 'moved' ? tellOrgChanged() : tellSessionEnded()),
  },
);

/** What tells that a tab, or the window the desktop app keeps the tracker in, may have slept. */
const WAKING = ['pageshow', 'online', 'focus'] as const;

function shownAgain(): void {
  if (document.visibilityState === 'visible') {
    live.wake();
  }
}

export function startLive(): void {
  live.start();
  document.addEventListener('visibilitychange', shownAgain);
  WAKING.forEach((name) => window.addEventListener(name, live.wake));
}

export function stopLive(): void {
  live.stop();
  document.removeEventListener('visibilitychange', shownAgain);
  WAKING.forEach((name) => window.removeEventListener(name, live.wake));
}

/**
 * Loading data again in the background failed: whether what is on screen can stay without a word of it.
 * That is so while it will be asked for once more by itself, and when the page as a whole says
 * what is wrong: the session is over, or acts in another organization.
 */
export function failsQuietly(error: unknown): boolean {
  if (error instanceof ApiError && error.code === 'unauthorized') {
    // The connection finds that out as well, and comes back once they have signed in again.
    live.doubt();
    tellSessionEnded();

    return true;
  }

  return (error instanceof ApiError && error.code === ORG_CHANGED) || (passing(error) && live.again());
}

/** Adds a listener that always calls the newest `handler`, while the component is mounted. */
function useListener<A extends unknown[]>(listeners: Set<(...args: A) => void>, handler: (...args: A) => void): void {
  const latest = useRef(handler);
  latest.current = handler;

  useEffect(() => {
    const listener = (...args: A) => latest.current(...args);
    listeners.add(listener);

    return () => {
      listeners.delete(listener);
    };
  }, [listeners]);
}

const nothing = () => undefined;

/**
 * Calls `handler` for every change announced by the server while the component is mounted, and
 * `missed` when changes may have gone by unheard: the connection was away, or could not keep up. Data
 * loaded with `useRemote` and a predicate needs no `missed` of its own.
 */
export function useLive(handler: (event: LiveEvent) => void, missed: () => void = nothing): void {
  useListener(liveListeners, handler);
  useListener(missedListeners, missed);
}

/** Calls `handler` when the administrator of the instance asks everybody to load the page again. */
export function useReloadRequest(handler: () => void): void {
  useListener(reloadListeners, handler);
}

/** How often a list of issues is loaded again at most, in ms, while changes keep coming: a bulk edit, or Jira taking one. */
export const ISSUES_PACE = 3000;
/** The same after what the person did themselves, on this page or in another tab: they look for it. */
const OWN_PACE = 1000;

/**
 * Calls `run` for the changes `accepts` takes, at most once in `every` ms, and sooner for one's own;
 * see `paced`. One change alone is not held up.
 */
export function useLivePace(accepts: (event: LiveEvent) => boolean, run: () => void, every: number): Pace {
  const latest = useRef(run);
  latest.current = run;
  const [pace] = useState(() => paced(() => latest.current(), every));

  useLive((event) => {
    if (accepts(event)) {
      pace.ask(event.actorId === loadedUser ? Math.min(OWN_PACE, every) : every);
    }
  });

  useEffect(() => pace.cancel, [pace]);

  return pace;
}

/**
 * True for a change that can alter what an issue looks like in a list: its own fields, its
 * sprint or version, or anything a module attached to it. Modules announce such changes with the issue
 * they concern, so lists need not know the modules' event names.
 */
export function changesIssues(event: LiveEvent): boolean {
  return event.issueId !== null || event.kind.startsWith('issue.') || event.kind.startsWith('sprint.') || event.kind.startsWith('version.');
}

// ---------- remote data ----------

export type Remote<T> = {
  data: T | undefined;
  error: string | null;
  loading: boolean;
  reload: () => Promise<void>;
  /** Replaces the data without asking the server, e.g. with the answer to a write. */
  set: (data: T) => void;
};

/**
 * Loads data and keeps it while it reloads. With `live`, it reloads when the server announces a
 * change the predicate accepts, at most once in `every` ms, and when changes may have been missed,
 * unless `catchesUp` says that this data needs none of that now.
 *
 * What loads again by itself and fails in passing (the server restarts) leaves the data on screen as
 * it is, without an error, for as long as it will be asked for again.
 */
export function useRemote<T>(load: () => Promise<T>, deps: DependencyList, live?: (event: LiveEvent) => boolean, every = 1000, catchesUp?: () => boolean): Remote<T> {
  const [data, setData] = useState<T | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  // Loads are numbered as they start. An answer counts unless one of a later load is on screen
  // already, so that a load that fails does not take an earlier one's good answer with it.
  const started = useRef(0);
  const settled = useRef(0);
  const running = useRef(false);
  const there = useRef(false);
  const loader = useRef(load);
  loader.current = load;
  const pace = useLivePace((event) => live?.(event) ?? false, () => void run(true), every);

  const run = useCallback(async (byItself: boolean) => {
    const mine = ++started.current;
    running.current = true;
    setLoading(true);

    try {
      const loaded = await loader.current();

      if (mine > settled.current) {
        settled.current = mine;
        there.current = true;
        setData(loaded);
        setError(null);
      }
    } catch (caught) {
      if (mine > settled.current && !(byItself && failsQuietly(caught) && there.current)) {
        setError(errorMessage(caught));
      }
    } finally {
      if (mine === started.current) {
        running.current = false;
        setLoading(false);
      }
    }
  }, []);
  const reload = useCallback(() => {
    pace.ran();

    return run(false);
  }, [pace, run]);

  useEffect(() => {
    // Whatever is still on its way was asked for something else.
    settled.current = started.current;
    there.current = false;
    setData(undefined);
    setError(null);
    void reload();
    // The dependency list belongs to the caller.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);

  useListener(missedListeners, () => {
    if (live && (catchesUp?.() ?? true)) {
      pace.ask();
    }
  });

  const set = useCallback(
    (next: T) => {
      // An answer still on its way is older than this; what it would have brought is asked for anew.
      if (running.current) {
        pace.ask(OWN_PACE);
      }

      settled.current = started.current;
      running.current = false;
      there.current = true;
      setData(next);
      setLoading(false);
    },
    [pace],
  );

  return { data, error, loading, reload, set };
}

// ---------- the current project ----------

const ProjectContext = createContext<{ project: Project; reload: () => Promise<void> } | null>(null);

export function ProjectProvider({ project, reload, children }: { project: Project; reload: () => Promise<void>; children: ReactNode }) {
  const value = useMemo(() => ({ project, reload }), [project, reload]);

  return <ProjectContext.Provider value={value}>{children}</ProjectContext.Provider>;
}

export function useProject(): Project {
  const context = useContext(ProjectContext);

  if (!context) {
    throw new Error('useProject outside of a project');
  }

  return context.project;
}

export function useProjectReload(): () => Promise<void> {
  const context = useContext(ProjectContext);

  return context?.reload ?? (async () => undefined);
}

const CONFIG_EVENTS = ['project.', 'sprint.', 'version.'];

/** A project with its whole configuration, reloaded when the configuration changes. */
export function useProjectData(key: string): Remote<Project> {
  const remote: Remote<Project> = useRemote(() => api.get<Project>(`/api/projects/${encodeURIComponent(key)}`), [key], (event) => {
    return remote.data !== undefined && event.projectId === remote.data.id && CONFIG_EVENTS.some((prefix) => event.kind.startsWith(prefix));
  });

  return remote;
}

/** Remembers a small piece of interface state per browser. */
export function useStored<T>(key: string, initial: T): [T, (value: T) => void] {
  const storageKey = `team-hub:${key}`;
  const [value, setValue] = useState<T>(() => {
    try {
      const stored = window.localStorage.getItem(storageKey);

      return stored === null ? initial : (JSON.parse(stored) as T);
    } catch {
      return initial;
    }
  });

  const store = useCallback(
    (next: T) => {
      setValue(next);

      try {
        window.localStorage.setItem(storageKey, JSON.stringify(next));
      } catch {
        // The choice still holds for this page view.
      }
    },
    [storageKey],
  );

  return [value, store];
}
