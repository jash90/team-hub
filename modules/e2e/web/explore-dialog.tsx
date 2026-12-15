// “Explore the app”: a member types a goal, and a runner explores the app at the project's address
// toward it with `e2e explore`, then sends the report back to the project (`docs/e2e-jobs.md` →
// "Exploring the app"). The address is the project's setting; the goal is what a member types, and
// where it is carried out what a member picks, as for a run. The model is the organization's, as
// an owner set it in Settings → AI agents (TEAM-27): its runner is handed the provider, the model
// and the key, unless the suite's own config sets a model of its own. A project needs no repository
// to explore (TEAM-24): without one, or without an e2e suite in it, the runner explores in
// team-hub's own suite, which signs in as the project's test accounts. Sent to the person's own
// desktop app while it holds their Codex (ChatGPT) sign-in, it can explore on that sign-in instead
// (TEAM-134): a Codex model on their ChatGPT plan, nothing of the organization's. Likewise on their
// Claude subscription, while that app's Claude Code login is one (TEAM-157).

import { useState, type FormEvent } from 'react';

import { api } from '@/api.ts';
import type { AgentSettings } from '@/bindings/AgentSettings.ts';
import type { E2eJob } from '@/bindings/E2eJob.ts';
import type { E2eSettings } from '@/bindings/E2eSettings.ts';
import type { Project } from '@/bindings/Project.ts';
import type { Runner } from '@/bindings/Runner.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, Dialog, Field, SkeletonRows, useBusy } from '@/components/ui.tsx';
import { hereRunner } from '@/desktop.ts';
import { currentLanguage, t } from '@/i18n/index.ts';
import { Link, navigate } from '@/router.tsx';
import { useRemote, useSession } from '@/session.tsx';

import { runnerCodexLimit, untilText } from './job-list.ts';
import { RunnerLine, canEdit, useTestRunners } from './jobs.tsx';
import { BASE, jobPath } from './shared.tsx';

/** As much as `e2e explore` takes for a goal. */
export const GOAL_MAX = 2000;

/**
 * The steps an exploration takes at most and its time limit in minutes (TEAM-133): what `e2e
 * explore --max-steps` and `--timeout` take (1 to 100 steps, 180000 to 7200000 ms). Left empty,
 * e2e's defaults: 8 steps, 10 minutes.
 */
export const STEPS_RANGE = [1, 100] as const;
export const MINUTES_RANGE = [3, 120] as const;

/** What the two budget fields hold, as typed; empty: e2e's default. */
export type Budgets = { steps: string; minutes: string };

export const NO_BUDGETS: Budgets = { steps: '', minutes: '' };

/**
 * The Codex models an exploration on a person's own Codex (ChatGPT) sign-in suggests (TEAM-134), the
 * first its default; any other id the person's plan serves may be typed.
 */
export const CODEX_MODELS = ['gpt-6.3-astra', 'gpt-6.2-astra', 'gpt-6.2-sol', 'gpt-6-luna'] as const;

/**
 * Whether a runner is the person's own desktop app and holds their Codex sign-in: somebody's computer
 * of theirs, not shared, whose agent work announces Codex on the sign-in (`codex-login`), which the app
 * does only while it is signed in. The agents run picker's rule for `codex-login` (`onOwnSignIn`).
 * While the sign-in is at its usage limit the app announces no `codex-login`, but its test work says
 * until when (TEAM-156): it still holds the sign-in, and an exploration sent to it waits.
 */
export function codexSignedIn(runner: Runner | null, userId: number, now: number = Date.now()): boolean {
  return (
    runner !== null &&
    runner.interactive &&
    !runner.shared &&
    runner.userId === userId &&
    (runner.work.some((work) => work.module === 'agents' && work.engines.some((engine) => engine === 'codex-login' || engine.startsWith('codex-login/'))) ||
      runnerCodexLimit(runner, now) !== null)
  );
}

/** Whether a Codex model as typed can be sent, as the server takes it; empty: the default. */
export function codexModelProblem(text: string): string | null {
  const typed = text.trim();

  return typed === '' || /^[a-z][a-z0-9.-]{0,63}$/.test(typed) ? null : t('A Codex model is named like gpt-6.3-astra: lowercase letters, digits, “.” and “-”, at most 64 characters, starting with a letter.');
}

/**
 * The Claude models an exploration on a person's own Claude subscription suggests (TEAM-157), the
 * first its default; any other id the subscription serves may be typed.
 */
export const CLAUDE_MODELS = ['claude-sonnet-5-5', 'claude-opus-5-5', 'claude-haiku-5-5'] as const;

/**
 * Whether a runner is the person's own desktop app and explores on their Claude subscription
 * (TEAM-157): somebody's computer of theirs, not shared, whose test work announces `claude-login`,
 * which the app does only while its Claude Code login is a subscription.
 */
export function claudeSubscribed(runner: Runner | null, userId: number): boolean {
  return (
    runner !== null &&
    runner.interactive &&
    !runner.shared &&
    runner.userId === userId &&
    runner.work.some((work) => work.module === 'e2e' && work.engines.includes('claude-login'))
  );
}

/**
 * Whether a runner is the person's own desktop app and verifies the tests made from an exploration on
 * their Claude subscription (TEAM-163): as `claudeSubscribed`, its test work announcing
 * `scenarios-claude-login`, which desktop 0.7.8 and newer do beside `claude-login`.
 */
export function claudeVerifies(runner: Runner | null, userId: number): boolean {
  return (
    runner !== null &&
    runner.interactive &&
    !runner.shared &&
    runner.userId === userId &&
    runner.work.some((work) => work.module === 'e2e' && work.engines.includes('scenarios-claude-login'))
  );
}

/** Whether a Claude model as typed can be sent, as the server takes it; empty: the default. */
export function claudeModelProblem(text: string): string | null {
  const typed = text.trim();

  return typed === '' || /^[a-z][a-z0-9.-]{0,63}$/.test(typed)
    ? null
    : t('A Claude model is named like claude-sonnet-5-5: lowercase letters, digits, “.” and “-”, at most 64 characters, starting with a letter.');
}

/**
 * What “Start exploring” adds for an exploration on the person's Codex sign-in (TEAM-134): where its
 * model comes from, and the Codex model typed (its default when empty). Nothing otherwise: the
 * organization's model, as before.
 */
export function codexLoginPayload(onCodexLogin: boolean, model: string): { modelSource?: 'codex-login'; model?: string } {
  return onCodexLogin ? { modelSource: 'codex-login', model: model.trim() === '' ? CODEX_MODELS[0] : model.trim() } : {};
}

/**
 * What “Start exploring” adds for an exploration on the person's Claude subscription (TEAM-157), as
 * `codexLoginPayload` does for Codex: where its model comes from, and the Claude model typed (its
 * default when empty).
 */
export function claudeLoginPayload(onClaudeLogin: boolean, model: string): { modelSource?: 'claude-login'; model?: string } {
  return onClaudeLogin ? { modelSource: 'claude-login', model: model.trim() === '' ? CLAUDE_MODELS[0] : model.trim() } : {};
}

/** Whose model an exploration runs on: the organization's, or one of the person's own sign-ins. */
export type ModelSource = 'org' | 'codex-login' | 'claude-login';

/**
 * “Model: the organization’s key / my Codex (ChatGPT) sign-in / my Claude subscription” (TEAM-134,
 * TEAM-157), each sign-in offered when the job goes to the person's own desktop app that holds it; with
 * a sign-in, its model, typed or picked from the suggestions, and what it means: the person's plan, and
 * what of it the suite's code can reach. `model` is the one typed for the source picked.
 */
export function ModelSourceFields({
  codex,
  claude,
  source,
  model,
  onSource,
  onModel,
  verifying = false,
}: {
  codex: boolean;
  claude: boolean;
  source: ModelSource;
  model: string;
  onSource: (source: ModelSource) => void;
  onModel: (model: string) => void;
  /** For the tests made from an exploration (TEAM-163), which the model verifies rather than explores. */
  verifying?: boolean;
}) {
  return (
    <>
      <div className="field" role="radiogroup" aria-label={t('Model')}>
        <strong>{t('Model')}</strong>
        <label className="check">
          <input type="radio" name="e2e-explore-model-source" checked={source === 'org'} onChange={() => onSource('org')} />
          <span>{t('the organization’s key')}</span>
        </label>
        {codex && (
          <label className="check">
            <input type="radio" name="e2e-explore-model-source" checked={source === 'codex-login'} onChange={() => onSource('codex-login')} />
            <span>{t('my Codex (ChatGPT) sign-in')}</span>
          </label>
        )}
        {claude && (
          <label className="check">
            <input type="radio" name="e2e-explore-model-source" checked={source === 'claude-login'} onChange={() => onSource('claude-login')} />
            <span>{t('my Claude subscription')}</span>
          </label>
        )}
      </div>
      {codex && source === 'codex-login' && <CodexModelField model={model} onChange={onModel} />}
      {claude && source === 'claude-login' && <ClaudeModelField model={model} onChange={onModel} verifying={verifying} />}
    </>
  );
}

/** The Codex model of an exploration on the person's Codex sign-in (TEAM-134). */
function CodexModelField({ model, onChange }: { model: string; onChange: (model: string) => void }) {
  const issue = codexModelProblem(model);

  return (
    <Field
      label={t('Codex model')}
      hint={
        issue ??
        t('It runs on your ChatGPT plan, through your desktop app’s Codex sign-in, and costs the organization nothing. The sign-in’s access token reaches the suite’s code while it explores: explore a branch whose code you trust.')
      }
    >
      <input
        className="input"
        list="e2e-codex-models"
        value={model}
        placeholder={CODEX_MODELS[0]}
        aria-label={t('Codex model')}
        onChange={(event) => onChange(event.target.value)}
      />
      <datalist id="e2e-codex-models">
        {CODEX_MODELS.map((id) => (
          <option key={id} value={id} />
        ))}
      </datalist>
    </Field>
  );
}

/**
 * The Claude model of an exploration on the person's Claude subscription (TEAM-157). The login itself
 * stays with the desktop app, which runs the model; the suite's code can still ask it while it explores.
 */
function ClaudeModelField({ model, onChange, verifying }: { model: string; onChange: (model: string) => void; verifying: boolean }) {
  const issue = claudeModelProblem(model);

  return (
    <Field
      label={t('Claude model')}
      hint={
        issue ??
        (verifying
          ? t('The tests run on your Claude subscription, through your desktop app’s Claude Code login, and cost the organization nothing. The login stays in the desktop app, but the suite’s code can ask the model through it while they run: verify on a commit whose code you trust.')
          : t('It runs on your Claude subscription, through your desktop app’s Claude Code login, and costs the organization nothing. The login stays in the desktop app, but the suite’s code can ask the model through it while it explores: explore a branch whose code you trust.'))
      }
    >
      <input
        className="input"
        list="e2e-claude-models"
        value={model}
        placeholder={CLAUDE_MODELS[0]}
        aria-label={t('Claude model')}
        onChange={(event) => onChange(event.target.value)}
      />
      <datalist id="e2e-claude-models">
        {CLAUDE_MODELS.map((id) => (
          <option key={id} value={id} />
        ))}
      </datalist>
    </Field>
  );
}

/** Whether the project's tests have a repository: without one, an exploration runs in team-hub's own suite. */
export function hasRepository(settings: E2eSettings): boolean {
  return settings.repo !== null || settings.projectRepo !== null;
}

/** Why nothing can be explored yet, or null when an exploration can start: only the app is needed. */
export function exploreBlocker(settings: E2eSettings): string | null {
  if (settings.appUrl === null) {
    return t('No app to explore is set for this project.');
  }

  return null;
}

/** Whether a typed goal can be sent: some text, not too long, and nothing e2e takes for an option. */
export function goalProblem(goal: string): string | null {
  const text = goal.trim();

  if (text === '') {
    return t('Say what the exploration is to find out.');
  }

  if (text.length > GOAL_MAX) {
    return t('At most {count} characters.', { count: GOAL_MAX });
  }

  if (text.startsWith('-')) {
    return t('The goal cannot start with -.');
  }

  return null;
}

/** Whether a budget as typed can be sent: empty (e2e's default) or a whole number within `range`. */
export function budgetProblem(text: string, [min, max]: readonly [number, number]): string | null {
  const typed = text.trim();

  if (typed === '' || (/^\d+$/.test(typed) && Number(typed) >= min && Number(typed) <= max)) {
    return null;
  }

  return t('A whole number from {min} to {max}.', { min, max });
}

/** A budget as typed: none when empty or not one `budgetProblem` lets through. */
function budgetOf(text: string, range: readonly [number, number]): number | null {
  return text.trim() === '' || budgetProblem(text, range) !== null ? null : Number(text.trim());
}

/**
 * What “Start signed in as” offers (TEAM-89): no sign-in, or one of the project's test accounts by
 * name, the session its setup test saves. Nothing else: no name typed by hand.
 */
export function sessionChoices(settings: E2eSettings): { value: string; label: string }[] {
  return [{ value: '', label: t('no sign-in') }, ...settings.accounts.map((account) => ({ value: account.name, label: account.name }))];
}

/** The session a choice of `sessionChoices` sends: none, or the account's name. */
export function sessionOf(choice: string): string | null {
  return choice === '' ? null : choice;
}

/**
 * What “Start exploring” posts: the goal trimmed, the session of the choice (`sessionOf`), whether
 * the agent starts without what earlier runs left (TEAM-29), left unticked, with it; and the steps
 * and the time limit in ms (TEAM-133), only those filled in.
 */
export function explorePayload(goal: string, onRunner: string | null, model: string | null, session: string, withoutBrief = false, budgets: Budgets = NO_BUDGETS) {
  const maxSteps = budgetOf(budgets.steps, STEPS_RANGE);
  const minutes = budgetOf(budgets.minutes, MINUTES_RANGE);

  return {
    kind: 'explore',
    goal: goal.trim(),
    onRunner,
    model,
    session: sessionOf(session),
    withoutBrief,
    ...(maxSteps !== null && { maxSteps }),
    ...(minutes !== null && { timeoutMs: minutes * 60_000 }),
  };
}

/**
 * “Steps” and “Time limit, minutes” (TEAM-133): what `e2e explore` takes at most, each left empty
 * for e2e's default. A value that is not a whole number in range says so under its field.
 */
export function BudgetFields({ value, onChange }: { value: Budgets; onChange: (value: Budgets) => void }) {
  const stepsIssue = budgetProblem(value.steps, STEPS_RANGE);
  const minutesIssue = budgetProblem(value.minutes, MINUTES_RANGE);

  return (
    <div className="form-row">
      <Field label={t('Steps')} hint={stepsIssue ?? t('{min} to {max}; 8 unless set.', { min: STEPS_RANGE[0], max: STEPS_RANGE[1] })}>
        <input
          className="input input-number"
          type="number"
          min={STEPS_RANGE[0]}
          max={STEPS_RANGE[1]}
          step={1}
          value={value.steps}
          placeholder="8"
          aria-label={t('Steps')}
          onChange={(event) => onChange({ ...value, steps: event.target.value })}
        />
      </Field>
      <Field
        label={t('Time limit, minutes')}
        hint={minutesIssue ?? t('{min} to {max}; 10 unless set. e2e keeps the last minute for its assessment.', { min: MINUTES_RANGE[0], max: MINUTES_RANGE[1] })}
      >
        <input
          className="input input-number"
          type="number"
          min={MINUTES_RANGE[0]}
          max={MINUTES_RANGE[1]}
          step={1}
          value={value.minutes}
          placeholder="10"
          aria-label={t('Time limit, minutes')}
          onChange={(event) => onChange({ ...value, minutes: event.target.value })}
        />
      </Field>
    </div>
  );
}

/**
 * “Bez wiedzy z poprzednich przebiegów” (TEAM-29): unticked, the runner hands the agent the titles
 * of the project's library steps and the findings earlier explorations reported, as its
 * instructions, never in the goal; ticked, it explores knowing nothing of them.
 */
export function WithoutBriefField({ value, onChange }: { value: boolean; onChange: (value: boolean) => void }) {
  return (
    <div className="field">
      <label className="check">
        <input type="checkbox" checked={value} onChange={(event) => onChange(event.target.checked)} />
        <span>{t('Without knowledge from earlier runs')}</span>
      </label>
      <span className="muted">
        {t('Otherwise the agent starts with the titles of the project’s library steps and the findings earlier explorations reported, so that it does not work them out or report them again.')}
      </span>
    </div>
  );
}

/** “Start signed in as”: no sign-in or one of the project's test accounts, picked from a list. */
export function SessionField({ settings, value, onChange }: { settings: E2eSettings; value: string; onChange: (value: string) => void }) {
  return (
    <Field label={t('Start signed in as')} hint={sessionHint(settings)}>
      <select className="input" value={value} aria-label={t('Start signed in as')} onChange={(event) => onChange(event.target.value)}>
        {sessionChoices(settings).map((choice) => (
          <option key={choice.value} value={choice.value}>
            {choice.label}
          </option>
        ))}
      </select>
    </Field>
  );
}

/**
 * What the field says under it: how an account's session comes about, and for a project with a
 * repository, whose suite may be the one that runs, that it has to save the session under the
 * account's name.
 */
export function sessionHint(settings: E2eSettings): string {
  const never = t('Never type a password into the goal: the model reads it and the job list shows it.');
  const repository = hasRepository(settings) ? ` ${t('The session must be saved in the repository’s suite under the account’s name.')}` : '';

  if (settings.accounts.length === 0) {
    return `${t('The project has no test accounts: a project administrator adds them in Project settings → Tests.')} ${never}`;
  }

  return `${t('A test account’s setup test signs in first.')}${repository} ${never}`;
}

/**
 * Whom explorations ask (TEAM-12): the provider and model an owner gave them in Settings → AI
 * agents, else the organization's default; with whether that provider has a key and whether this
 * month's budget is spent.
 */
function explorationProvider(settings: AgentSettings): { name: string; keyConfigured: boolean; models: AgentSettings['models']; defaultModel: string; capReached: boolean } {
  const entry = settings.activityModels?.find((each) => each.activity === 'explore');
  const asks = (() => {
    if (!entry || entry.effectiveProvider === settings.provider) {
      const name = settings.providers.find((each) => each.id === settings.provider)?.name ?? settings.provider;

      return { name, keyConfigured: settings.keyConfigured, models: settings.models, defaultModel: entry?.effectiveModel ?? settings.defaultModel, capReached: settings.serverStatus === 'cap_reached' };
    }

    const provider = settings.providers.find((each) => each.id === entry.effectiveProvider);
    const keyConfigured = provider?.keyConfigured ?? false;

    return { name: provider?.name ?? entry.effectiveProvider, keyConfigured, models: provider?.models ?? [], defaultModel: entry.effectiveModel, capReached: keyConfigured && !entry.ready };
  })();

  // A catalog provider (OpenRouter) lists only its own default until its catalog is kept: the
  // model explorations were given is offered by its id, or the picker would show another one.
  if (asks.models.length > 0 && !asks.models.some((model) => model.id === asks.defaultModel)) {
    const given = { id: asks.defaultModel, name: asks.defaultModel, inputPrice: null, outputPrice: null, contextLength: null, supportsTools: true, created: null, pricesAsOf: null };

    return { ...asks, models: [given, ...asks.models] };
  }

  return asks;
}

/**
 * The organization's model for explorations: its provider, the models a job may name and the
 * default, when an owner set a key and lets explorations' runners have it. Null otherwise (or when
 * AI agents are switched off): the runner then leaves the model to the suite.
 */
export function organizationModel(settings: AgentSettings | null): { provider: string; models: AgentSettings['models']; defaultModel: string } | null {
  const asks = settings && explorationProvider(settings);

  if (!settings || !asks?.keyConfigured || !settings.exploreKeyToRunners) {
    return null;
  }

  return { provider: asks.name, models: asks.models, defaultModel: asks.defaultModel };
}

/** What the dialog warns of about the model, or null when the organization's model is ready. */
export function modelWarning(settings: AgentSettings | null): string | null {
  const asks = settings && explorationProvider(settings);

  if (!settings || !asks?.keyConfigured) {
    return t('The organization has no model key: an owner sets it in Settings → AI agents. Unless your suite sets its own model, the exploration stops before its first step.');
  }

  if (!settings.exploreKeyToRunners) {
    return t('The organization’s model key is not handed to runners: an owner allows it in Settings → AI agents. Unless your suite sets its own model, the exploration stops before its first step.');
  }

  if (asks.capReached) {
    return t('The organization has spent this month’s budget for the model: an exploration starts again once an owner raises the cap in Settings → AI agents.');
  }

  return null;
}

/**
 * Whether a runner said it explores an app (a desktop app or runner from explorations on), and, with
 * `ownSuite`, that it makes a suite of its own for a project without a repository, or whose repository
 * is not known to have a suite (from TEAM-24 on).
 */
function explores(runner: Runner, ownSuite: boolean): boolean {
  return runner.work.some((work) => work.module === 'e2e' && work.what.includes('explorations') && (!ownSuite || work.what.includes('own suites')));
}

/**
 * Where an exploration can go, of the runners that test the project: the ones that explore and
 * can be named (one's own, connected or not, since the job waits; services that are there), and
 * whether a connected runner that takes jobs from the queue explores. A runner that does not
 * explore never takes one, so it is neither offered nor counted; nor is one that makes no suite of
 * its own when the server says the exploration may need one (`settings.mayNeedOwnSuite`).
 */
export function explorers(runners: Runner[], userId: number, settings?: Pick<E2eSettings, 'mayNeedOwnSuite'>): { nameable: Runner[]; queueExplores: boolean } {
  const able = runners.filter((runner) => explores(runner, settings?.mayNeedOwnSuite ?? false));

  return {
    nameable: able.filter((runner) => runner.userId === userId || (!runner.interactive && runner.online)),
    queueExplores: able.some((runner) => runner.online && runner.work.some((work) => work.module === 'e2e' && !work.pinnedOnly)),
  };
}

function ExploreDialog({ project, settings, onClose }: { project: Project; settings: E2eSettings; onClose: () => void }) {
  const { user, userById } = useSession();
  const runners = useTestRunners(project);
  const [goal, setGoal] = useState('');
  const [session, setSession] = useState('');
  // Ticked: the agent starts without what earlier runs left (TEAM-29).
  const [withoutBrief, setWithoutBrief] = useState(false);
  // The steps and the time limit as typed (TEAM-133); empty: e2e's defaults.
  const [budgets, setBudgets] = useState<Budgets>(NO_BUDGETS);
  // The model a member picked; null: the provider's default.
  const [model, setModel] = useState<string | null>(null);
  // On one of the person's own sign-ins instead: Codex (TEAM-134) or their Claude subscription
  // (TEAM-157), each with its model as typed.
  const [source, setSource] = useState<ModelSource>('org');
  const [codexModel, setCodexModel] = useState('');
  const [claudeModel, setClaudeModel] = useState('');
  const [touched, setTouched] = useState(false);
  // Everyone in the organization may read it; a 404 is an instance with AI agents switched off.
  const agents = useRemote(() => api.get<AgentSettings>('/api/m/agents/settings').catch(() => null), []);
  const orgModel = organizationModel(agents.data ?? null);
  // A runner's id when the job is sent to that one; null leaves it to the queue. Inside the
  // desktop app the computer it runs on comes first, when it explores this project: its runner
  // takes only what is sent to it by default.
  const [onRunner, setOnRunner] = useState<string | null>(hereRunner);
  const [busy, run] = useBusy();
  const { nameable, queueExplores } = explorers(runners.data ?? [], user.id, settings);
  const pinned = nameable.find((runner) => runner.id === onRunner) ?? null;
  // Only on the person's own desktop app that holds the sign-in: picking another runner, or the queue,
  // ends it.
  const codexOffered = codexSignedIn(pinned, user.id);
  const codexLogin = codexOffered && source === 'codex-login';
  const claudeOffered = claudeSubscribed(pinned, user.id);
  const claudeLogin = claudeOffered && source === 'claude-login';
  const onSignIn = codexLogin || claudeLogin;
  // Its sign-in at its usage limit (TEAM-156): the job is taken, and waits until then.
  const codexLimit = codexLogin ? runnerCodexLimit(pinned, Date.now()) : null;
  // The organization's key, its owner's switch and its monthly cap have nothing to do with a sign-in.
  const warning = agents.data === undefined || onSignIn ? null : modelWarning(agents.data);
  // With the organization's model ready to hand on, the one warning left is a spent budget.
  const capReached = !onSignIn && orgModel !== null && modelWarning(agents.data ?? null) !== null;
  const goalIssue = goalProblem(goal);
  const problem = goalIssue ?? budgetProblem(budgets.steps, STEPS_RANGE) ?? budgetProblem(budgets.minutes, MINUTES_RANGE);
  // A model the server would refuse for the sign-in holds the job back too.
  const blocked = problem ?? (codexLogin ? codexModelProblem(codexModel) : claudeLogin ? claudeModelProblem(claudeModel) : null);
  // Sent once the runners are known, so the job goes where the dialog says it goes.
  const runnersKnown = runners.data !== undefined || runners.error !== null;

  function submit(event: FormEvent): void {
    event.preventDefault();
    setTouched(true);

    if (blocked) {
      return;
    }

    void run(async () => {
      // The model only one a member picked, and only with a key to ask it with: left out, the
      // provider's default when a runner takes the job, or the suite's own model without a key. On the
      // person's Codex sign-in or Claude subscription, that one's model instead.
      const job = await api.post<E2eJob>(`${BASE}/projects/${project.key}/jobs`, {
        ...explorePayload(goal, pinned?.id ?? null, orgModel && !onSignIn ? model : null, session, withoutBrief, budgets),
        ...codexLoginPayload(codexLogin, codexModel),
        ...claudeLoginPayload(claudeLogin, claudeModel),
      });

      onClose();
      navigate(jobPath(project.key, job.id));
    });
  }

  return (
    <Dialog
      title={t('Explore the app')}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" icon="play" type="submit" form="e2e-explore-form" disabled={busy || !runnersKnown || capReached || (touched && blocked !== null)}>
            {t('Start exploring')}
          </Button>
        </>
      }
    >
      <form id="e2e-explore-form" className="form" onSubmit={submit}>
        <p className="muted">
          {t('A runner opens {url} and an AI agent explores it toward your goal, then reports what it found, with the steps to reproduce each finding.', { url: settings.appUrl ?? '' })}
          {!hasRepository(settings) && ` ${t('The project has no repository: the runner explores in team-hub’s own suite.')}`}
        </p>
        <Field label={t('Goal')} hint={touched && goalIssue ? goalIssue : t('What to explore and how, in a sentence or a few: a page, a flow, or the whole app. Add limits right here, such as “stop before paying”.')}>
          <textarea
            className="input"
            rows={4}
            maxLength={GOAL_MAX}
            autoFocus
            value={goal}
            placeholder={t('Explore the checkout like a first-time buyer and report anything off; stop before paying')}
            aria-label={t('Goal')}
            onChange={(event) => setGoal(event.target.value)}
          />
        </Field>
        <SessionField settings={settings} value={session} onChange={setSession} />
        <WithoutBriefField value={withoutBrief} onChange={setWithoutBrief} />
        <BudgetFields value={budgets} onChange={setBudgets} />
        {(codexOffered || claudeOffered) && (
          <ModelSourceFields
            codex={codexOffered}
            claude={claudeOffered}
            source={codexLogin ? 'codex-login' : claudeLogin ? 'claude-login' : 'org'}
            model={claudeLogin ? claudeModel : codexModel}
            onSource={setSource}
            onModel={claudeLogin ? setClaudeModel : setCodexModel}
          />
        )}
        {codexLimit !== null && (
          <p className="e2e-hold">
            <Icon name="clock" size={14} />
            {t('Your Codex sign-in has reached its usage limit: the exploration waits until {time}, then your desktop app takes it.', {
              time: untilText(codexLimit, Date.now(), currentLanguage() === 'pl' ? 'pl-PL' : 'en-GB'),
            })}
          </p>
        )}
        {!onSignIn && orgModel && orgModel.models.length > 0 && (
          <Field label={t('Model')} hint={t('{provider}, with the organization’s key. A model your suite sets itself is used instead.', { provider: orgModel.provider })}>
            <select className="input" value={model ?? orgModel.defaultModel} aria-label={t('Model')} onChange={(event) => setModel(event.target.value)}>
              {orgModel.models.map((option) => (
                <option key={option.id} value={option.id}>
                  {option.name}
                </option>
              ))}
            </select>
          </Field>
        )}
        {warning && (
          <p className="e2e-hold">
            <Icon name="alert" size={14} />
            {warning}
          </p>
        )}
        <p className="e2e-hold">
          <Icon name="alert" size={14} />
          {t('The agent clicks freely and can change data: explore a test or staging copy, not production. The video is not masked.')}
        </p>
        <div className="e2e-where-pick" role="radiogroup" aria-label={t('Where it is carried out')}>
          <strong>{t('Where it is carried out')}</strong>
          {!runnersKnown && <SkeletonRows rows={2} />}
          <label className="e2e-where">
            <input type="radio" name="e2e-explore-where" checked={!pinned} onChange={() => setOnRunner(null)} />
            <span>
              <strong>{t('Any runner that fits')}</strong>
              <span className="muted">{t('The first connected runner that explores apps for this project takes the job.')}</span>
            </span>
          </label>
          {nameable.map((runner) => (
            <label key={runner.id} className="e2e-where">
              <input type="radio" name="e2e-explore-where" checked={pinned?.id === runner.id} onChange={() => setOnRunner(runner.id)} />
              <RunnerLine runner={runner} owner={userById(runner.userId)?.name} />
            </label>
          ))}
        </div>
        {!pinned && runners.data && !queueExplores && (
          <p className="e2e-hold">
            <Icon name="alert" size={14} />
            {t('No connected runner that takes jobs from the queue can explore an app: an up-to-date desktop app or runner can. The job waits until one connects.')}
          </p>
        )}
        {!pinned && (budgets.steps.trim() !== '' || budgets.minutes.trim() !== '') && (
          <p className="e2e-hold">
            <Icon name="alert" size={14} />
            {t('Steps and a time limit need an up-to-date desktop app or runner: an older one does not take this job, so it waits in the queue until one that can takes it.')}
          </p>
        )}
        {pinned && !pinned.online && (
          <p className="e2e-hold">
            <Icon name="alert" size={14} />
            {t('{name} is not connected right now. The job waits for it.', { name: pinned.name })}
          </p>
        )}
      </form>
    </Dialog>
  );
}

/** The button that starts an exploration, with why it cannot when something is missing. */
export function ExploreButton({ project, settings }: { project: Project; settings: E2eSettings | undefined }) {
  const [open, setOpen] = useState(false);

  if (!canEdit(project) || !settings) {
    return null;
  }

  const blocker = exploreBlocker(settings);

  return (
    <span className="e2e-run-tests">
      {blocker && settings.appUrl === null && (
        <span className="muted e2e-run-tests-why">
          {project.role === 'admin' ? <Link href={`/p/${project.key}/settings/e2e`}>{t('Set the app to explore')}</Link> : t('A project administrator sets the app to explore in the project’s settings.')}
        </span>
      )}
      <Button icon="search" disabled={blocker !== null} title={blocker ?? undefined} onClick={() => setOpen(true)}>
        {t('Explore the app')}
      </Button>
      {open && <ExploreDialog project={project} settings={settings} onClose={() => setOpen(false)} />}
    </span>
  );
}
