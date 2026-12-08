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
