import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type DependencyList, type ReactNode } from 'react';

import { api, errorMessage, setCsrf, setShownOrg } from './api.ts';
import type { Bootstrap } from './bindings/Bootstrap.ts';
import type { Project } from './bindings/Project.ts';
import type { User } from './bindings/User.ts';
import { currentLanguage, t } from './i18n/index.ts';
import { setLegal } from './legal.ts';
import { onSite } from './links.ts';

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

/** The CSRF token of the session the page was loaded for. */
let loadedCsrf: string | null = null;

export async function loadBootstrap(): Promise<Bootstrap> {
  const boot = await api.get<Bootstrap>('/api/bootstrap');

  // The session got another token: it was moved to another organization, whose projects may
  // have the same keys as the one this page shows. The whole page, its live stream too, starts
  // again there.
  if (loadedCsrf !== null && boot.csrf !== null && boot.csrf !== loadedCsrf) {
    window.location.assign('/');
  }

  loadedCsrf = boot.csrf;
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
 * crafted link) loads the start page.
 */
export async function switchOrg(orgId: number, to = '/'): Promise<void> {
  await api.post('/api/session/org', { orgId });
  window.location.replace(onSite(to, window.location.origin));
}

// ---------- live changes ----------

const liveListeners = new Set<(event: LiveEvent) => void>();
let source: EventSource | null = null;

export function startLive(): void {
  if (source) {
    return;
  }

  source = new EventSource('/api/stream');
  source.addEventListener('change', (message) => {
    try {
      const event = JSON.parse((message as MessageEvent<string>).data) as LiveEvent;

      for (const listener of liveListeners) {
        listener(event);
      }
    } catch {
      // A malformed event is skipped; the next one is independent of it.
    }
  });
}

export function stopLive(): void {
  source?.close();
  source = null;
}

/** Calls `handler` for every change announced by the server while the component is mounted. */
export function useLive(handler: (event: LiveEvent) => void): void {
  const latest = useRef(handler);
  latest.current = handler;

  useEffect(() => {
    const listener = (event: LiveEvent) => latest.current(event);
    liveListeners.add(listener);

    return () => {
      liveListeners.delete(listener);
    };
  }, []);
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
 * Loads data and keeps it while it reloads. With `live`, it reloads (debounced) when the
 * server announces a change the predicate accepts.
 */
export function useRemote<T>(load: () => Promise<T>, deps: DependencyList, live?: (event: LiveEvent) => boolean): Remote<T> {
  const [data, setData] = useState<T | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const generation = useRef(0);
  const loader = useRef(load);
  loader.current = load;

  const reload = useCallback(async () => {
    const mine = ++generation.current;
    setLoading(true);

    try {
      const loaded = await loader.current();

      if (mine === generation.current) {
        setData(loaded);
        setError(null);
      }
    } catch (caught) {
      if (mine === generation.current) {
        setError(errorMessage(caught));
      }
    } finally {
      if (mine === generation.current) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    setData(undefined);
    setError(null);
    void reload();
    // The dependency list belongs to the caller.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);

  const timer = useRef<number | undefined>(undefined);
  const accepts = useRef(live);
  accepts.current = live;

  useLive((event) => {
    if (!accepts.current?.(event)) {
      return;
    }

    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => void reload(), 200);
  });

  useEffect(() => () => window.clearTimeout(timer.current), []);

  return { data, error, loading, reload, set: setData };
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
