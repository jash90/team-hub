// How the Jira settings speak of the organization's Atlassian connection (TEAM-56). The phrases
// are put in the interface's language where they are shown (`t`), so that this stays plain.
import type { JiraSettings } from '@/bindings/JiraSettings.ts';

export type AtlassianNote = { ok: boolean; phrase: string; values: Record<string, string> };

/** What the organization's Atlassian connection means for Jira, when Jira Cloud goes through it. */
export function atlassianNote(settings: JiraSettings): AtlassianNote | null {
  if (settings.source !== 'atlassian') {
    return null;
  }

  switch (settings.atlassianState) {
    case 'connected':
      return {
        ok: true,
        phrase: "Jira Cloud goes through the organization's Atlassian connection, to {site}. The address, e-mail and token are not used.",
        values: { site: settings.siteUrl ?? '' },
      };
    case 'choosing':
      return { ok: false, phrase: 'An owner still has to choose the Atlassian site of this organization. Until then nothing is read from Jira or sent to it.', values: {} };
    default:
      return {
        ok: false,
        phrase: 'The connection to Atlassian has stopped working. Until an owner connects it again, nothing is read from Jira or sent to it; the API token is not used instead.',
        values: {},
      };
  }
}

/**
 * What an owner connects to Atlassian again for, when the organization's connection was granted
 * less of Jira than the app asks for now (it was made before a permission was added).
 */
export function reconnectNote(settings: JiraSettings): AtlassianNote | null {
  if (settings.missingScopes.length === 0) {
    return null;
  }

  return {
    ok: false,
    phrase:
      settings.source === 'token'
        ? "Reconnect to Atlassian to grant {scopes}: the organization's connection was made before Jira needed them. Until then Jira Cloud uses the address, e-mail and token below."
        : "Reconnect to Atlassian to grant {scopes}: the organization's connection was made before Jira needed them. Until then nothing is read from Jira or sent to it.",
    values: { scopes: settings.missingScopes.join(', ') },
  };
}
