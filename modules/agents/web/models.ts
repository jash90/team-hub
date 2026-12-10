import type { AgentCatalogRefresh } from '@/bindings/AgentCatalogRefresh.ts';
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

// The model picker's logic (TEAM-11), apart from the picker so that it is tested without a page.
// Its features are those of openrouter-model-picker (https://github.com/jash90/openrouter-model-picker):
// "Text search across id, name and vendor, vendor filter, sorting (name / cheapest / newest /
// context), keyboard navigation", "live prices per 1M tokens on each row" and "prices as of" with
// a "Refresh prices" button; here for every provider, not only OpenRouter.

/** How the picker orders the models. */
export type ModelSort = 'name' | 'cheapest' | 'newest' | 'context';

/** The vendor a provider's own models come from, where the id names none ("claude-sonnet-5-5"). */
const PROVIDER_VENDORS: Record<AgentProvider, string> = { anthropic: 'anthropic', openai: 'openai', openrouter: 'openrouter', zai: 'z-ai' };

/**
 * Vendors' names: openrouter-model-picker's `DEFAULT_VENDOR_LABELS` (src/format.ts), with Z.AI
 * written as team-hub writes the provider, and Meta's second prefix.
 */
export const VENDOR_LABELS: Readonly<Record<string, string>> = {
  openai: 'OpenAI',
  anthropic: 'Anthropic',
  google: 'Google',
  meta: 'Meta',
  'meta-llama': 'Meta',
  mistralai: 'Mistral',
  perplexity: 'Perplexity',
  'x-ai': 'xAI',
  deepseek: 'DeepSeek',
  qwen: 'Qwen',
  cohere: 'Cohere',
  amazon: 'Amazon',
  microsoft: 'Microsoft',
  nvidia: 'NVIDIA',
  moonshotai: 'Moonshot',
  'z-ai': 'Z.AI',
  openrouter: 'OpenRouter',
};

/**
 * The prefixes one vendor has more than one of, each with the one it is listed under (TEAM-95):
 * OpenRouter files Meta's Llama models under `meta-llama/` and its later ones under `meta/`, which
 * the vendor filter would otherwise list as two vendors called Meta.
 */
export const VENDOR_ALIASES: Readonly<Record<string, string>> = {
  'meta-llama': 'meta',
};

/**
 * Who makes a model: the prefix of an OpenRouter id ("openai/gpt-6-luna" is OpenAI's), as its
 * vendor is listed (`VENDOR_ALIASES`), else the provider's own vendor.
 */
export function vendorOf(model: AgentModel, provider: AgentProvider): string {
  const slash = model.id.indexOf('/');
  const prefix = slash > 0 ? model.id.slice(0, slash) : PROVIDER_VENDORS[provider];

  return VENDOR_ALIASES[prefix] ?? prefix;
}

/** A vendor's name: a known one as it writes itself, another with its words capitalised ("arcee-ai" is "Arcee Ai"). */
export function vendorLabel(vendor: string): string {
  return VENDOR_LABELS[vendor] ?? vendor.replace(/-/g, ' ').replace(/\b\w/g, (letter) => letter.toUpperCase());
}

/** A provider's name, as it writes itself ("OpenAI", "Z.AI"). */
export function providerLabel(provider: AgentProvider): string {
  return vendorLabel(PROVIDER_VENDORS[provider]);
}

/** The vendors of the models, each with how many models it has, the one with most first. */
export function vendorsOf(models: AgentModel[], provider: AgentProvider): { vendor: string; label: string; count: number }[] {
  const counts = new Map<string, number>();

  for (const model of models) {
    const vendor = vendorOf(model, provider);
    counts.set(vendor, (counts.get(vendor) ?? 0) + 1);
  }

  return [...counts].map(([vendor, count]) => ({ vendor, label: vendorLabel(vendor), count })).sort((a, b) => b.count - a.count || a.label.localeCompare(b.label));
}

/**
 * What the "cheapest" order goes by: the price of a million tokens at three input tokens to one
 * output token, as openrouter-model-picker's `blendedPricePerM` does; null when a price is not
 * known, which that picker would count as free.
 */
export function blendedPrice(model: AgentModel): number | null {
  return model.inputPrice === null || model.outputPrice === null ? null : model.inputPrice * 0.75 + model.outputPrice * 0.25;
}

/**
 * The orders that mean something for these models: "cheapest" only where some model has its
 * prices, "newest" only where some has a date, "context size" only where some has a context.
 */
export function sortsFor(models: AgentModel[]): ModelSort[] {
  return [
    'name',
    ...(models.some((model) => blendedPrice(model) !== null) ? (['cheapest'] as const) : []),
    ...(models.some((model) => model.created !== null) ? (['newest'] as const) : []),
    ...(models.some((model) => model.contextLength !== null) ? (['context'] as const) : []),
  ];
}

/** The text without accents and in lower case, as the other pickers' filter folds it. */
function fold(text: string): string {
  return text
    .normalize('NFD')
    .replace(/[̀-ͯ]/g, '')
    .replace(/ł/gi, 'l')
    .toLowerCase();
}

/** Ascending, the models without a value last, and those of equal value by name. */
function byValue(value: (model: AgentModel) => number | null, descending = false): (a: AgentModel, b: AgentModel) => number {
  return (a, b) => {
    const [first, second] = [value(a), value(b)];

    if (first === null || second === null) {
      return (first === null ? 1 : 0) - (second === null ? 1 : 0) || a.name.localeCompare(b.name);
    }

    return (descending ? second - first : first - second) || a.name.localeCompare(b.name);
  };
}

const ORDERS: Record<ModelSort, (a: AgentModel, b: AgentModel) => number> = {
  name: (a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id),
  cheapest: byValue(blendedPrice),
  newest: byValue((model) => model.created, true),
  context: byValue((model) => model.contextLength, true),
};

/**
 * The models the picker shows: of the vendor chosen (`all` for every one), holding every word
 * typed in their id, name or vendor's name (accents and case aside), in the order chosen.
 */
export function shownModels(models: AgentModel[], provider: AgentProvider, view: { query: string; vendor: string; sort: ModelSort }): AgentModel[] {
  const words = fold(view.query).split(/\s+/).filter(Boolean);
  const kept = models.filter((model) => {
    const vendor = vendorOf(model, provider);
    const text = fold(`${model.id} ${model.name} ${vendorLabel(vendor)}`);

    return (view.vendor === 'all' || vendor === view.vendor) && words.every((word) => text.includes(word));
  });

  return kept.sort(ORDERS[view.sort]);
}

/**
 * The values of the picker's rows, top to bottom: the organization's default first (null) when
 * the picker offers it and nothing narrows the list, then the models shown. With a word typed
 * the first model is the first row, so that Enter takes the best match, not the default.
 */
export function rowValues(shown: AgentModel[], offersDefault: boolean, narrowed: boolean): (string | null)[] {
  return [...(offersDefault && !narrowed ? [null] : []), ...shown.map((model) => model.id)];
}

export type PickerView = {
  /** The orders offered, and the one in use (by name when the one chosen is not offered). */
  sorts: ModelSort[];
  order: ModelSort;
  vendors: { vendor: string; label: string; count: number }[];
  /** The vendor in use: `all` when the one chosen is not in the list. */
  vendor: string;
  shown: AgentModel[];
  rows: (string | null)[];
  /** The row under the cursor; -1 when there is none. */
  at: number;
};

/** What the open picker shows for what is typed, the vendor and order chosen, and its cursor. */
export function pickerView(
  models: AgentModel[],
  provider: AgentProvider,
  offersDefault: boolean,
  state: { query: string; vendor: string; sort: ModelSort; cursor: number },
): PickerView {
  const sorts = sortsFor(models);
  const order = sorts.includes(state.sort) ? state.sort : 'name';
  const vendors = vendorsOf(models, provider);
  const vendor = vendors.some((entry) => entry.vendor === state.vendor) ? state.vendor : 'all';
  const shown = shownModels(models, provider, { query: state.query, vendor, sort: order });
  const rows = rowValues(shown, offersDefault, state.query.trim() !== '' || vendor !== 'all');

  // The list may have changed under the cursor (a refresh): it stays on a row.
  return { sorts, order, vendors, vendor, shown, rows, at: Math.min(state.cursor, rows.length - 1) };
}

/**
 * Where a key moves the picker's cursor among `count` rows; null for a key that does not move it.
 * Home and End move it only with Ctrl or Cmd held (`jump`): alone they move the caret of the
 * search field, as in any text field.
 */
export function movedCursor(cursor: number, count: number, key: string, jump = false): number | null {
  const last = Math.max(count - 1, 0);
  const moves: Record<string, number> = { ArrowDown: cursor + 1, ArrowUp: cursor - 1, PageDown: cursor + 10, PageUp: cursor - 10, ...(jump ? { Home: 0, End: last } : {}) };

  return key in moves ? Math.min(Math.max(moves[key], 0), last) : null;
}

/**
 * The row Enter takes (TEAM-95): the one under the cursor; undefined when there is none, and Enter
 * then does nothing. `pickerView` keeps the cursor on a row while any is shown, so there is none
 * only when no row is shown (`at` is -1). A row is a model's id, or null for the organization's
 * default.
 */
export function enterRow(rows: (string | null)[], at: number): { row: string | null } | undefined {
  return at >= 0 && at < rows.length ? { row: rows[at] } : undefined;
}

/**
 * Where the list of the picker scrolls to show a row (TEAM-95), in pixels from its top, or null
 * when the row is in view already: only the list scrolls, never the panel around it, so the
 * search field and the filters above the list stay where they are. `row` is the row's top and
 * height within the list's content; `centre` puts the row in the middle of the list (the model
 * chosen, when the picker opens), else the list moves only as far as needed (the keyboard).
 */
export function listScroll(list: { scrollTop: number; height: number }, row: { top: number; height: number }, centre = false): number | null {
  const bottom = row.top + row.height;

  if (centre) {
    const top = Math.max(Math.round(row.top - (list.height - row.height) / 2), 0);

    return top === list.scrollTop ? null : top;
  }

  if (row.top < list.scrollTop) {
    return row.top;
  }

  if (bottom > list.scrollTop + list.height) {
    return bottom - list.height;
  }

  return null;
}

/**
 * The element id of a row of the picker under `base`: from the row's value, not its place, so the
 * active row's id changes when a filter changes what the first row is, and a screen reader reads
 * the new one. The organization's default (null) has an id no model id can make.
 */
export function optionId(base: string, row: string | null): string {
  return row === null ? `${base}-default` : `${base}-model-${encodeURIComponent(row)}`;
}

/**
 * What the pickers say about the catalog: why it could not be read, unless a refresh has brought
 * one since. The catalog's data and its error stand together only then: a load that fails leaves
 * no data, and a new source clears both.
 */
export function catalogError<T>(data: T | undefined, error: string | null): string | null {
  return data === undefined ? error : null;
}

/** A price in US dollars per million tokens, as openrouter-model-picker writes it: "$2.00", "$0.0500", "$0"; "?" when not known. */
export function perMillion(amount: number | null): string {
  if (amount === null) {
    return '?';
  }

  if (amount === 0) {
    return '$0';
  }

  return amount < 0.01 ? `$${amount.toFixed(4)}` : `$${amount.toFixed(2)}`;
}

/** What the prices of the list are as of: a day (`2026-12-08`) or a moment (RFC 3339); null when no model says. */
export function pricesAsOf(models: AgentModel[]): string | null {
  return models.find((model) => model.pricesAsOf !== null)?.pricesAsOf ?? null;
}

/**
 * What the pickers say after "Refresh prices" (TEAM-12), as a phrase to translate: the prices were
 * fetched now; or why they did not change: fetched less than a minute ago, OpenRouter could not be
 * reached (the server then answers with the catalog it keeps), or another reader is fetching them
 * right now. Null for a provider's own list, which is never fetched.
 */
export function refreshPhrase(outcome: AgentCatalogRefresh): string | null {
  const phrases: Record<AgentCatalogRefresh, string | null> = {
    fetched: 'Prices refreshed just now',
    throttled: 'Prices were refreshed less than a minute ago; try again in a minute',
    busy: 'Someone else is refreshing the prices right now; these are the latest kept',
    unreachable: 'OpenRouter could not be reached; these are the prices kept from before',
    listed: null,
  };

  return phrases[outcome];
}
