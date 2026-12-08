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

/** What the settings say of Jira's webhooks (TEAM-57): a note, and what it says of a project count or a reason. */
export type WebhookNote = AtlassianNote & {
  /** The server's own words for what went wrong, to be put in the interface's language where it is shown. */
  reason: string | null;
  /** Another note, for projects Jira took no webhook for. */
  leftOut: AtlassianNote | null;
};

/** Whether Jira's changes come as they happen (its webhooks) or on a timer, and why. */
export function webhookNote(settings: JiraSettings): WebhookNote | null {
  const webhook = settings.webhook;
  const leftOut: AtlassianNote | null =
    webhook.leftOut > 0
      ? { ok: false, phrase: 'Tied projects left out of the webhooks: {count}. Jira takes no more webhooks from one person; they are read on a timer.', values: { count: String(webhook.leftOut) } }
      : null;
  const note = (ok: boolean, phrase: string, values: Record<string, string> = {}, reason: string | null = null): WebhookNote => ({ ok, phrase, values, reason, leftOut });

  if (settings.source === 'server') {
    return note(true, 'Jira Server and Data Center send no webhooks here: projects that send their changes to Jira read it every 5 minutes.');
  }

  if (settings.source !== 'atlassian') {
    return null;
  }

  switch (webhook.state) {
    case 'registered':
      return note(true, "Jira's webhooks are registered: Jira says at once what changes in the tied projects ({projects}). They are refreshed a week before they run out on {expires}.", {
        projects: String(webhook.projects),
        expires: webhook.expiresAt ?? '',
      });
    case 'pending':
      return note(true, "Jira's webhooks are registered within a minute. Until then, projects that send their changes to Jira read it every 5 minutes.");
    case 'failed':
      return note(false, "Jira's webhooks are not working: {reason}. Until then, projects that send their changes to Jira read it every 5 minutes.", {}, webhook.error ?? '');
    default:
      return note(true, 'No project here is tied to a project of the Atlassian site, so no webhook is registered.');
  }
}
