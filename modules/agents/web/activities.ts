import type { AgentActivity } from '@/bindings/AgentActivity.ts';
import type { AgentActivityModel } from '@/bindings/AgentActivityModel.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';
import type { AgentProviderSettings } from '@/bindings/AgentProviderSettings.ts';
import type { AgentRunKind } from '@/bindings/AgentRunKind.ts';
import type { AgentSettings } from '@/bindings/AgentSettings.ts';

// A provider and model per activity (TEAM-12), apart from the settings card so that it is tested
// without a page: which activities there are, whom each asks, and what a change of one saves.

/** Every activity, in the order the settings list them: the server's kinds of run, then explorations. */
export const ACTIVITIES: AgentActivity[] = ['refine', 'breakdown', 'summarize', 'triage', 'custom', 'intake', 'explore'];

/** The activity of a run of `kind`; null for work in code, which a runner's own engine does. */
export function activityOfKind(kind: AgentRunKind): AgentActivity | null {
  return kind === 'implement' || kind === 'review' ? null : kind;
}

/**
 * The entry of `activity`: the settings' own, or, from a server that lists none, the
 * organization's default.
 */
export function activityEntry(settings: AgentSettings, activity: AgentActivity): AgentActivityModel {
  return (
    settings.activityModels?.find((entry) => entry.activity === activity) ?? {
      activity,
      provider: null,
      model: null,
      effectiveProvider: settings.provider,
      effectiveModel: settings.defaultModel,
      fallsBack: false,
      ready: settings.serverStatus === 'ready',
      refusal: null,
    }
  );
}

/**
 * Whom a run of `activity` asks: the provider's settings (its models and address), the model it
 * takes unless the run names one, and whether that is the activity's own (`own`) rather than the
 * organization's default.
 */
export function activityProvider(settings: AgentSettings, activity: AgentActivity): { provider: AgentProviderSettings; model: string; ready: boolean; own: boolean } {
  const entry = activityEntry(settings, activity);
  const provider = settings.providers.find((each) => each.id === entry.effectiveProvider) ?? settings.providers[0];

  return { provider, model: entry.effectiveModel, ready: entry.ready, own: entry.provider !== null && !entry.fallsBack };
}

/** Whether the instance's administrator lets the organization use `provider`; a server from before they could says nothing, which allows it. */
export function providerAllowed(settings: AgentSettings, provider: AgentProvider): boolean {
  const allowed = settings.limits?.allowedProviders ?? null;

  return allowed === null || allowed.includes(provider);
}

/** The models of `provider` the administrator lets the organization use; null: every one. */
export function allowedModels(settings: AgentSettings, provider: AgentProvider): string[] | null {
  return settings.limits?.allowedModels[provider] ?? null;
}

/**
 * The providers an activity may be given: those with a key that the instance's administrator
 * allows. The one assigned stays offered when its key is gone or it is no longer allowed, so the
 * picker still shows what is set.
 */
export function assignableProviders(settings: AgentSettings, entry: AgentActivityModel): AgentProviderSettings[] {
  return settings.providers.filter((provider) => (provider.keyConfigured && providerAllowed(settings, provider.id)) || provider.id === entry.provider);
}

/** What Save sends for one activity: a provider and one of its models (null: its default), or null for the organization's default. */
export function activityChange(activity: AgentActivity, provider: AgentProvider | null, model: string | null): { activityModels: { activity: AgentActivity; provider: AgentProvider | null; model: string | null }[] } {
  return { activityModels: [{ activity, provider, model: provider === null ? null : model }] };
}

/**
 * Why an activity does not ask what it was given, as a phrase to translate: its provider has no
 * key any more, so the organization's default stands in. Null while it asks what it was given.
 */
export function fallbackPhrase(entry: AgentActivityModel): string | null {
  return entry.fallsBack ? '{provider} has no key any more, so this uses the organization’s default: {model}.' : null;
}

/**
 * Whether the server takes runs now, over the kinds it is allowed to carry out (TEAM-12): `ready`
 * while one of them can be (its provider has a key and the month's cap is not spent),
 * `cap_reached` when the cap stops kinds that have a key, `no_key` when none has a provider with
 * a key. `serverStatus` describes the organization's default alone, which an organization whose
 * activities all have a provider of their own need not have set. `ai_off` while the instance's
 * administrator has turned the organization's AI off, `not_allowed` when they allow none of the
 * providers and models the kinds would ask.
 */
export function serverState(settings: AgentSettings): 'ready' | 'no_key' | 'cap_reached' | 'ai_off' | 'not_allowed' {
  if (settings.limits?.aiOff) {
    return 'ai_off';
  }

  const entries = settings.serverKinds.flatMap((kind) => {
    const activity = activityOfKind(kind);

    return activity === null ? [] : [activityEntry(settings, activity)];
  });

  if (entries.length === 0) {
    return settings.serverStatus === 'ready' || settings.serverStatus === 'cap_reached' || settings.serverStatus === 'not_allowed' ? settings.serverStatus : 'no_key';
  }

  if (entries.some((entry) => entry.ready)) {
    return 'ready';
  }

  if (entries.every((entry) => entry.refusal)) {
    return 'not_allowed';
  }

  return entries.some((entry) => settings.providers.some((provider) => provider.id === entry.effectiveProvider && provider.keyConfigured)) ? 'cap_reached' : 'no_key';
}
