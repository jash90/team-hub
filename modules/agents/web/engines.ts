// A run's engine and provider (TEAM-33, docs/agent-runs.md): shown on the run, kept by Retry.
// There is no picker yet (TEAM-39): a run that asks for none is Claude Code with Anthropic.
import type { AgentEngine } from '@/bindings/AgentEngine.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';
import type { AgentRun } from '@/bindings/AgentRun.ts';
import type { PersonalKeyState } from '@/bindings/PersonalKeyState.ts';

import { providerLabel } from './models.ts';

const ENGINE_LABELS: Record<AgentEngine, string> = { 'claude-code': 'Claude Code', codex: 'Codex' };
/** `AgentEngine::default_provider` on the server. */
const DEFAULT_PROVIDERS: Record<AgentEngine, AgentProvider> = { 'claude-code': 'anthropic', codex: 'openai' };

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
  const name = modelKeyName(engineProvider(run));

  return keys?.some((key) => key.name === name && key.set) ?? true;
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
