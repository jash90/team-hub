import { useMemo, type ReactNode } from 'react';

import type { Bootstrap } from './bindings/Bootstrap.ts';
import type { Issue } from './bindings/Issue.ts';
import type { IssueRow } from './bindings/IssueRow.ts';
import type { Project } from './bindings/Project.ts';
import type { RunnerWork } from './bindings/RunnerWork.ts';
import type { IconName } from './components/icon.tsx';
import { addTranslations } from './i18n/index.ts';
import type { Params } from './router.tsx';
import { useSession } from './session.tsx';

export type NavEntry = { id: string; label: () => string; icon: IconName; path: string };

/** A column a module adds to the operator's table of organizations' storage: a header, and a cell per organization. */
export type StorageColumn = { label: () => string; Cell: (props: { orgId: number }) => ReactNode };

/** A field of a scheduled task's form that the module draws itself; the value is text. */
export type TaskFieldInput = (props: { projectKey: string; value: string; onChange: (value: string) => void }) => ReactNode;

/**
 * What a module's inputs in a form for issues are given. `value` is what the form sends under the
 * module's id in `ext`, undefined when that is nothing, and `onChange` replaces it. In the bulk edit
 * (`bulk`) the inputs say which values change: leaving one as it is differs from taking it off.
 */
export type IssueInputsProps = { projectKey: string; value: unknown; onChange: (value: unknown) => void; bulk: boolean };

/**
 * The web half of a module. Everything is optional: a module shows up only in the places
 * it has something for.
 */
export type WebModule = {
  /** The same id as the server half. */
  id: string;
  /** Entries in a project's navigation. */
  projectNav?: (projectKey: string) => NavEntry[];
  /** Entries in the main navigation. */
  globalNav?: () => NavEntry[];
  /** Full pages; a pattern under `/p/:key/` renders inside the project. */
  routes?: { pattern: string; render: (params: Params) => ReactNode }[];
  /** Small marks on an issue's card or row (it is given the module's `ext` entry). */
  badges?: (props: { issue: IssueRow }) => ReactNode;
  /**
   * A panel on the issue page, given `issue.panels[id]`. `reload` loads the issue again. `reloadText`
   * does so after the person had its description changed here, and shows the new one: a description
   * changed elsewhere is only announced to whoever reads the old one.
   */
  issuePanel?: (props: { issue: Issue; reload: () => void; reloadText: () => void }) => ReactNode;
  /**
   * Inputs for the module's own values of an issue, which its `write_issue` reads: in the form for a
   * new issue, and in the bulk edit when all the chosen issues are of one project.
   */
  issueInputs?: (props: IssueInputsProps) => ReactNode;
  /** Other ways to create issues, offered as tabs beside the form in the "Create issue" dialog. */
  createModes?: { id: string; label: () => string; render: (props: { projectKey: string | null; onClose: () => void }) => ReactNode }[];
  /** A section of "My work", given `dashboard.ext[id]`. */
  dashboard?: (props: { data: unknown }) => ReactNode;
  /** Tabs in a project's settings. */
  projectSettings?: { id: string; label: () => string; render: (project: Project) => ReactNode }[];
  /** A card on everybody's own profile, under their account. */
  profile?: () => ReactNode;
  /** Tabs in the settings; `adminOnly` ones are shown to the organization's owners alone, and
   *  to the instance's administrator too when they are also `operator`. */
  settings?: { id: string; label: () => string; adminOnly?: boolean; operator?: boolean; render: () => ReactNode }[];
  /**
   * The instance operator's Settings → Storage: a card of the module's own under the
   * organizations' storage, and a column of the organizations' table. `Provider` wraps both, so
   * that the card and every cell of the column share what the module loads once.
   */
  instanceStorage?: {
    Provider: (props: { children: ReactNode }) => ReactNode;
    card: () => ReactNode;
    column?: StorageColumn;
  };
  /** Where projects can be brought from, offered while there is none (an `adminOnly` one to owners). */
  projectSource?: { label: () => string; path: string; adminOnly?: boolean };
  /** Another way to start a project, offered in the New project dialog beside an empty project and
   *  the templates (an `adminOnly` one to owners). Chosen, it takes the dialog's body; `onClose`
   *  closes the dialog. */
  newProject?: { label: () => string; description: () => string; adminOnly?: boolean; render: (props: { onClose: () => void }) => ReactNode };
  /** Another way to start a knowledge base space, offered in the New space dialog beside an empty
   *  space (an `adminOnly` one to owners). Chosen, it takes the dialog's body; `onClose` closes the
   *  dialog. `onBusy` says whether it is at work (an import under way): meanwhile the dialog keeps
   *  the other ways and its own closing locked, so what it says when done is not lost. */
  newSpace?: {
    label: () => string;
    description: () => string;
    adminOnly?: boolean;
    render: (props: { onClose: () => void; onBusy: (busy: boolean) => void }) => ReactNode;
  };
  /** What a runner does for this module, in a few words, for the list of runners. */
  runnerWork?: (work: RunnerWork) => string;
  /** Polish for the module's phrases. */
  polish?: Record<string, string>;
  /** Inputs for fields of its own scheduled tasks, by `<task kind>.<field name>`; others get the plain ones. */
  taskFields?: Record<string, TaskFieldInput>;
};

type Screens = () => Promise<{ default: WebModule }>;

/**
 * Every module that has screens, by its id: one line each, and all the interface knows about
 * a module. The screens are a chunk of their own, fetched only when the server has the module
 * and it is switched on. The order here is the order of navigation entries, panels and tabs.
 */
const SCREENS: Record<string, Screens> = {
  fields: () => import('../../modules/fields/web/index.tsx'),
  github: () => import('../../modules/github/web/index.tsx'),
  gitlab: () => import('../../modules/gitlab/web/index.tsx'),
  wiki: () => import('../../modules/wiki/web/index.tsx'),
  confluence: () => import('../../modules/confluence/web/index.tsx'),
  jira: () => import('../../modules/jira/web/index.tsx'),
  timeline: () => import('../../modules/timeline/web/index.tsx'),
  reports: () => import('../../modules/reports/web/index.tsx'),
  e2e: () => import('../../modules/e2e/web/index.tsx'),
  agents: () => import('../../modules/agents/web/index.tsx'),
  automation: () => import('../../modules/automation/web/index.tsx'),
};

const loaded = new Map<string, WebModule>();
const reported = new Set<string>();

/**
 * Fetches, side by side, the screens of the modules that are switched on and not here yet.
 * The application calls this before it hands a bootstrap to the session, so a module that
 * counts as switched on has its screens: at the start, and when one is switched on later.
 * Returns the ids of the modules whose screens could not be fetched, each only the first
 * time. Such a module is left out of the interface and asked for again on the next call,
 * though a browser may remember the failure until the page is reloaded.
 */
export async function loadModules(boot: Bootstrap): Promise<string[]> {
  // The instance's administrator keeps a module's pieces about the whole instance (`useInstanceModules`)
  // even when it is switched off for their own organization.
  const operator = boot.user?.role === 'admin';
  const wanted = boot.modules.filter((module) => module.enabled && (!module.offInOrg || operator) && module.id in SCREENS && !loaded.has(module.id));
  const failed: string[] = [];

  await Promise.all(
    wanted.map(async ({ id }) => {
      try {
        const module = (await SCREENS[id]()).default;

        if (module.polish) {
          addTranslations(module.polish);
        }

        loaded.set(id, module);
      } catch (error) {
        console.warn(`The screens of the module "${id}" could not be loaded`, error);

        if (!reported.has(id)) {
          reported.add(id);
          failed.push(id);
        }
      }
    }),
  );

  return failed;
}

/**
 * The modules that are compiled in and switched on for the instance, whether or not switched off
 * for the organization the session acts in: for what the instance's administrator sets about the
 * whole instance (Settings → Storage), which a module off for their own organization keeps.
 */
export function useInstanceModules(): WebModule[] {
  const { moduleOnInstance } = useSession();

  return useMemo(
    () =>
      Object.keys(SCREENS).flatMap((id) => {
        const module = moduleOnInstance(id) ? loaded.get(id) : undefined;

        return module ? [module] : [];
      }),
    [moduleOnInstance],
  );
}

/**
 * The modules that are compiled in and switched on. Given a project (its key or its id),
 * those that are not switched off in that project.
 */
export function useModules(project?: string | number | null): WebModule[] {
  const { boot, moduleEnabled } = useSession();

  return useMemo(() => {
    const enabled = Object.keys(SCREENS).flatMap((id) => {
      const module = moduleEnabled(id) ? loaded.get(id) : undefined;

      return module ? [module] : [];
    });

    if (project === undefined || project === null) {
      return enabled;
    }

    const off = boot.projects.find((candidate) => (typeof project === 'number' ? candidate.id === project : candidate.key === project))?.disabledModules ?? [];

    return off.length > 0 ? enabled.filter((module) => !off.includes(module.id)) : enabled;
  }, [boot, moduleEnabled, project]);
}
