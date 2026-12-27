// A run's engine and provider (TEAM-33, docs/agent-runs.md): shown on the run, kept by Retry, and
// picked when a run in code is ordered (TEAM-39), from what the runners offer and the keys the
// person stored, starting from the person's default, else the project's. A run that asks for none
// is Claude Code with Anthropic.
import type { AgentEngine } from '@/bindings/AgentEngine.ts';
import type { AgentModel } from '@/bindings/AgentModel.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';
import type { AgentRun } from '@/bindings/AgentRun.ts';
import type { AgentRunChoice } from '@/bindings/AgentRunChoice.ts';
import type { AgentRunDefaults } from '@/bindings/AgentRunDefaults.ts';
import type { AgentRunKind } from '@/bindings/AgentRunKind.ts';
import type { AgentRunner } from '@/bindings/AgentRunner.ts';
import type { AgentRunnerEngine } from '@/bindings/AgentRunnerEngine.ts';
import type { PersonalKeyState } from '@/bindings/PersonalKeyState.ts';

import { providerLabel } from './models.ts';

const ENGINE_LABELS: Record<AgentEngine, string> = { 'claude-code': 'Claude Code', codex: 'Codex', 'codex-login': 'Codex (ChatGPT)' };
/** `AgentEngine::default_provider` on the server. */
const DEFAULT_PROVIDERS: Record<AgentEngine, AgentProvider> = { 'claude-code': 'anthropic', codex: 'openai', 'codex-login': 'openai' };

/**
 * `AgentEngine::on_own_sign_in` on the server: the engine works with the sign-in of the person at the
 * runner, not with a key (TEAM-100), so only the requester's own desktop app takes such a run.
 */
export function onOwnSignIn(engine: AgentEngine): boolean {
  return engine === 'codex-login';
}

export function engineLabel(engine: AgentEngine): string {
  return ENGINE_LABELS[engine];
}

/**
 * Whether the run asked for an engine or a provider: then only a runner that announces them takes
 * it, never the server. While the server holds a run, its provider is whom the server asked.
 */
export function asksEngine(run: Pick<AgentRun, 'engine' | 'provider' | 'runnerId'>): boolean {
  return run.engine !== 'claude-code' || (run.runnerId !== 'server' && run.provider !== null);
}

/** The provider a runner's engine uses for the run: the one it asked for, else the engine's own. */
export function engineProvider(run: Pick<AgentRun, 'engine' | 'provider'>): AgentProvider {
  return run.provider ?? DEFAULT_PROVIDERS[run.engine];
}

/** `AgentProvider::personal_key` on the server: the key a person stores for a provider (Settings → My keys). */
const MODEL_KEYS: Record<AgentProvider, string> = {
  anthropic: 'anthropic_api_key',
  openai: 'openai_api_key',
  openrouter: 'openrouter_api_key',
  zai: 'zai_api_key',
};

/** The name of the person's key a shared runner needs for a run with this provider. */
export function modelKeyName(provider: AgentProvider): string {
  return MODEL_KEYS[provider];
}

/**
 * Whether the person stored their key for the run's provider, which a shared runner works with
 * (TEAM-34). Unknown while the keys load: then nothing is held back.
 */
export function hasModelKey(keys: Pick<PersonalKeyState, 'name' | 'set'>[] | undefined, run: Pick<AgentRun, 'engine' | 'provider'>): boolean {
  // A run on the person's own sign-in needs no key: no shared runner ever takes it.
  return onOwnSignIn(run.engine) || hasKeyFor(keys, engineProvider(run));
}

/** Whether the person stored their key for `provider`; unknown while the keys load: yes. */
export function hasKeyFor(keys: Pick<PersonalKeyState, 'name' | 'set'>[] | undefined, provider: AgentProvider): boolean {
  const name = modelKeyName(provider);

  return keys?.some((key) => key.name === name && key.set) ?? true;
}

/**
 * Whether the run page names the engine (TEAM-104): for a run a runner took, or one that waits for
 * a runner (it asked for an engine, or works in a repository). Never for the server's run, nor for
 * one an MCP client holds (runner id `mcp-<userId>`, `runner_tools.rs`): that client may be any
 * agent, so the page cannot say which engine ran it.
 */
export function showsEngine(run: Pick<AgentRun, 'engine' | 'provider' | 'runnerId' | 'repo'>): boolean {
  if (run.runnerId === 'server' || heldByMcp(run.runnerId)) {
    return false;
  }

  return asksEngine(run) || run.runnerId !== null || !!run.repo;
}

/**
 * Whether an MCP client holds the run: `mine` in `runner_tools.rs` holds it for `mcp-<userId>`, a
 * number. A runner's own id of another shape that starts with `mcp-` is a runner's.
 */
function heldByMcp(runnerId: string | null): boolean {
  return runnerId !== null && /^mcp-\d+$/.test(runnerId);
}

/** How the run page names what a runner carries the run out with: "Codex · OpenAI". */
export function engineLine(run: Pick<AgentRun, 'engine' | 'provider'>): string {
  return `${engineLabel(run.engine)} · ${providerLabel(engineProvider(run))}`;
}

/** What Retry starts: the run as it was asked, with its engine and provider when it asked for them. */
export function retryBody(run: AgentRun): Record<string, unknown> {
  return {
    kind: run.kind,
    instructions: run.instructions,
    model: run.model,
    repo: run.repo,
    shared: run.shared,
    parentKey: run.issueKey ? null : run.parentKey,
    ...(asksEngine(run) ? { engine: run.engine, provider: engineProvider(run) } : {}),
  };
}

// ---------- the picker of a run in code (TEAM-39) ----------

/** `AgentEngine::works_with` on the server, for when the server's list of pairs has not come yet. */
const SUPPORTED: { engine: AgentEngine; provider: AgentProvider }[] = [
  { engine: 'claude-code', provider: 'anthropic' },
  { engine: 'claude-code', provider: 'zai' },
  { engine: 'claude-code', provider: 'openrouter' },
  { engine: 'codex', provider: 'openai' },
  { engine: 'codex-login', provider: 'openai' },
];

/** What a run that asks for nothing is: Claude Code with Anthropic, with the runner's default model. */
export const FALLBACK_CHOICE: AgentRunChoice = { engine: 'claude-code', provider: 'anthropic', model: null };

/** The pairs to pick from: the server's, or the supported ones until they come. */
export function pickablePairs(defaults: Pick<AgentRunDefaults, 'pairs'> | undefined): { engine: AgentEngine; provider: AgentProvider }[] {
  return defaults?.pairs.map(({ engine, provider }) => ({ engine, provider })) ?? SUPPORTED;
}

export function samePair(a: { engine: AgentEngine; provider: AgentProvider }, b: { engine: AgentEngine; provider: AgentProvider }): boolean {
  return a.engine === b.engine && a.provider === b.provider;
}

/**
 * A phrase to translate with its values: why a pair cannot be picked now, and where that is put
 * right (`keys`: Settings → My keys; `runners`: the Runners page; null: in the dialog itself).
 */
export type PairReason = { phrase: string; values: Record<string, string>; fix: 'keys' | 'runners' | null };

/** One engine and provider in the picker: whether it can be picked now, and why not. */
export type PairOption = { engine: AgentEngine; provider: AgentProvider; available: boolean; reason: PairReason | null };

/** Whether the runner's last heartbeat announced the engine with the provider. */
export function announces(runner: Pick<AgentRunner, 'engines'>, engine: AgentEngine, provider: AgentProvider): boolean {
  return runner.engines.some((entry) => entry.engine === engine && entry.providers.includes(provider));
}

/** Whether the runner takes runs of this kind in this project, as `claim` on the server decides. */
export function worksOn(runner: Pick<AgentRunner, 'kinds' | 'projects'>, kind: AgentRunKind, projectKey: string): boolean {
  return runner.kinds.includes(kind) && (runner.projects === null || runner.projects.some((key) => key.trim().toUpperCase() === projectKey.toUpperCase()));
}

/**
 * Whether a run started without a repository could not go on (TEAM-227). A runner nobody sits at works
 * only in the repository a run names, and the server fills it in only when the project has exactly one
 * connected. `takers`: the runner the run is sent to, or those that may take it now.
 */
export function needsRepository(repository: string, connected: number | undefined, takers: Pick<AgentRunner, 'interactive'>[]): boolean {
  return !repository.trim() && connected !== undefined && connected !== 1 && takers.length > 0 && takers.every((runner) => !runner.interactive);
}

type PairInput = {
  pairs: { engine: AgentEngine; provider: AgentProvider }[];
  /** Null while they load: then nothing is held back. */
  runners: AgentRunner[] | null;
  kind: AgentRunKind;
  projectKey: string;
  userId: number;
  /** The runner the run is sent to by name; null: the queue. */
  chosen: AgentRunner | null;
  /** "Let anyone's runner take it". */
  shared: boolean;
  keys: Pick<PersonalKeyState, 'name' | 'set'>[] | undefined;
};

/**
 * What can be picked, as the server decides who takes a run (`SELECT` and `claim` in
 * `modules/agents/src/runs.rs`): sent by name, the runner must announce the pair, and when it is the
 * team's, the person needs their key for the provider. In the queue, a connected runner that works
 * on the project and would be offered the run must announce it, with the same rule for the key.
 * Claude Code with Anthropic can always be picked for the queue: such a run waits there for a runner,
 * as every run did before engines.
 */
export function pairOptions({ pairs, runners, kind, projectKey, userId, chosen, shared, keys }: PairInput): PairOption[] {
  return pairs.map(({ engine, provider }) => {
    const option = (reason: PairReason | null): PairOption => ({ engine, provider, available: reason === null, reason });
    const values = { engine: engineLabel(engine), provider: providerLabel(provider) };

    if (chosen) {
      if (!announces(chosen, engine, provider)) {
        return option({ phrase: '{name} does not offer {engine} with {provider}.', values: { ...values, name: chosen.name }, fix: null });
      }

      return option(
        chosen.shared && !hasKeyFor(keys, provider)
          ? { phrase: '{name} is the team’s runner and works with your own {provider} key, which you have not stored yet.', values: { ...values, name: chosen.name }, fix: 'keys' }
          : null,
      );
    }

    if (runners === null || samePair({ engine, provider }, FALLBACK_CHOICE)) {
      return option(null);
    }

    const offering = runners.filter((runner) => runner.online && !runner.pinnedOnly && worksOn(runner, kind, projectKey) && announces(runner, engine, provider));

    // Only the person's own desktop app runs it, with their own sign-in: never somebody else's
    // computer, even when anyone's runner may take the run (`claim` on the server).
    if (onOwnSignIn(engine)) {
      return option(
        offering.some((runner) => runner.interactive && !runner.shared && runner.userId === userId)
          ? null
          : { phrase: '{engine} runs only on your own desktop app, once you sign in to Codex there (Settings → Codex).', values, fix: null },
      );
    }

    const takers = offering.filter((runner) => runner.shared || runner.userId === userId || shared);

    if (takers.some((runner) => !runner.shared || hasKeyFor(keys, provider))) {
      return option(null);
    }

    if (takers.length > 0) {
      return option({ phrase: 'The team’s runner offers it with your own {provider} key, which you have not stored yet.', values, fix: 'keys' });
    }

    if (offering.length > 0) {
      return option({ phrase: 'Only other people’s runners offer it. Tick “Let anyone’s runner take it, not only mine” to let one of them take it.', values, fix: null });
    }

    return option({ phrase: 'No connected runner that works on this project offers {engine} with {provider}.', values, fix: 'runners' });
  });
}

/** Where the picker started from, when a default was passed over because it cannot be picked now. */
export type SkippedDefault = { source: 'personal' | 'project'; choice: AgentRunChoice };

/**
 * What the picker starts with: the person's default, else the project's, else Claude Code with
 * Anthropic (`run_defaults::resolve` on the server), passing over a default that cannot be picked
 * now, which is then named.
 */
export function seedChoice(defaults: Pick<AgentRunDefaults, 'personal' | 'project'> | undefined, options: PairOption[]): { choice: AgentRunChoice; skipped: SkippedDefault[] } {
  const skipped: SkippedDefault[] = [];
  const candidates: [SkippedDefault['source'], AgentRunChoice | null | undefined][] = [
    ['personal', defaults?.personal],
    ['project', defaults?.project],
  ];

  for (const [source, choice] of candidates) {
    if (!choice) {
      continue;
    }

    if (options.find((option) => samePair(option, choice))?.available) {
      return { choice, skipped };
    }

    skipped.push({ source, choice });
  }

  return { choice: FALLBACK_CHOICE, skipped };
}

/** The phrase that says a default was passed over. */
export function skippedPhrase(skipped: SkippedDefault): string {
  return skipped.source === 'personal'
    ? 'Your default, {pair}, cannot be picked right now, so the next one is filled in.'
    : 'This project’s default, {pair}, cannot be picked right now, so the next one is filled in.';
}

/** "Codex · OpenAI", for a choice. */
export function choiceLine(choice: Pick<AgentRunChoice, 'engine' | 'provider'>): string {
  return `${engineLabel(choice.engine)} · ${providerLabel(choice.provider)}`;
}

/**
 * Whether the engine can be pointed at the model of the provider (`run_defaults::engine_takes_model`
 * on the server, which mirrors the desktop runner): on Z.AI no Claude model, on OpenRouter only an
 * `anthropic/…` one. The lists of Anthropic and OpenAI hold only their own models.
 */
export function engineTakesModel(engine: AgentEngine, provider: AgentProvider, model: string): boolean {
  const plain = model.trim().replace(/\[1m\]$/, '').toLowerCase();

  if (engine === 'claude-code' && provider === 'zai') {
    return !plain.startsWith('claude') && !plain.includes('/');
  }

  if (engine === 'claude-code' && provider === 'openrouter') {
    return plain.startsWith('anthropic/') || plain.startsWith('~anthropic/');
  }

  return (engine === 'claude-code' && provider === 'anthropic') || ((engine === 'codex' || engine === 'codex-login') && provider === 'openai') ? !plain.includes('/') : false;
}

/** The provider's models the engine can use. */
export function engineModels(engine: AgentEngine, provider: AgentProvider, models: AgentModel[]): AgentModel[] {
  return models.filter((model) => engineTakesModel(engine, provider, model.id));
}

/**
 * The model a run for the pair likely gets when none is picked (`AgentRunPair::default_model`), shown
 * by the picker; the run names none, and the runner picks it.
 */
export function pairDefaultModel(defaults: Pick<AgentRunDefaults, 'pairs'> | undefined, choice: Pick<AgentRunChoice, 'engine' | 'provider'>): string | undefined {
  return defaults?.pairs.find((pair) => samePair(pair, choice))?.defaultModel;
}

/**
 * What the run is ordered with: the engine and provider picked, and the model only when one was
 * picked, or named by the default the picker started from. Left at the runner's default, the run
 * names none, so the runner chooses it as for every run before TEAM-39: the provider's default, for
 * Anthropic the runner's own, for Codex the engine's.
 */
export function choiceBody(choice: AgentRunChoice): { engine: AgentEngine; provider: AgentProvider; model: string | null } {
  return { engine: choice.engine, provider: choice.provider, model: choice.model ?? null };
}

/** The engines a runner announced, for a line about it: "Claude Code (Anthropic, Z.AI), Codex (OpenAI)". */
export function enginesText(engines: AgentRunnerEngine[]): string {
  return engines.map((entry) => `${engineLabel(entry.engine)} (${entry.providers.map(providerLabel).join(', ')})`).join(', ');
}

/** The `engine/provider` pairs of the Runners page as engines; pairs this page does not know are dropped. */
export function pairsAsEngines(pairs: string[]): AgentRunnerEngine[] {
  const engines: AgentRunnerEngine[] = [];

  for (const pair of pairs) {
    const [engine, provider] = pair.split('/') as [AgentEngine, AgentProvider];

    if (!(engine in ENGINE_LABELS) || !(provider in MODEL_KEYS)) {
      continue;
    }

    const known = engines.find((entry) => entry.engine === engine);

    if (known) {
      known.providers.push(provider);
    } else {
      engines.push({ engine, providers: [provider] });
    }
  }

  return engines;
}

