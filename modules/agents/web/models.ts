import type { AgentModel } from '@/bindings/AgentModel.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';

/** Whether a provider's models come from its catalog (`GET /providers/{id}/models`), not from the settings. */
export function hasCatalog(provider: AgentProvider): boolean {
  return provider === 'openrouter';
}

/**
 * What the pickers' catalog is read for: the provider and the address it is read from, so that it
 * is read again when an owner saves another address; null for a provider without a catalog.
 */
export function catalogSource(provider: AgentProvider | undefined, apiUrl: string | undefined): string | null {
  return provider !== undefined && hasCatalog(provider) ? `${provider} ${apiUrl ?? ''}` : null;
}

/** How long the pickers wait before asking for the catalog again while the server fetches it the first time. */
export const CATALOG_RETRY_MS = 2000;

/** How many times they ask again: the server gives up on a fetch after 20 seconds. */
const CATALOG_RETRIES = 12;

/**
 * Reads the catalog with `load`, asking again after a while for as long as the server answers that
 * it is fetching it for the first time (503 `fetching`), so the pickers get it when that fetch is
 * done instead of keeping its "try again shortly". Any other failure is thrown at once.
 */
export async function readCatalog<T>(load: () => Promise<T>, wait: (ms: number) => Promise<void> = (ms) => new Promise((done) => setTimeout(done, ms))): Promise<T> {
  for (let retries = CATALOG_RETRIES; ; retries--) {
    try {
      return await load();
    } catch (error) {
      if (retries === 0 || (error as { code?: unknown } | null)?.code !== 'fetching') {
        throw error;
      }

      await wait(CATALOG_RETRY_MS);
    }
  }
}

/** How many tokens a model reads at once, short: "1M", "1.05M", "200K", "8192". */
export function contextText(tokens: number): string {
  const short = (value: number) => String(Math.round(value * 100) / 100);

  if (tokens >= 1_000_000) {
    return `${short(tokens / 1_000_000)}M`;
  }

  return tokens >= 10_000 ? `${short(tokens / 1000)}K` : String(tokens);
}

function price(amount: number | null): string {
  return amount === null ? '?' : `$${amount}`;
}

/**
 * The models as a picker offers them, found by their id as well as their name. `detailed` adds the
 * prices per million tokens, input / output, and how much the model reads at once where known.
 */
export function modelOptions(models: AgentModel[], detailed: boolean): { value: string; label: string; keywords: string }[] {
  return models.map((model) => {
    const parts = detailed ? [model.name, `${price(model.inputPrice)} / ${price(model.outputPrice)}`, ...(model.contextLength === null ? [] : [contextText(model.contextLength)])] : [model.name];

    return { value: model.id, label: parts.join(' · '), keywords: model.id };
  });
}
