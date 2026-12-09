// How the Jira settings speak of the organization's Atlassian connection (TEAM-56). The phrases
// are put in the interface's language where they are shown (`t`), so that this stays plain.
import type { JiraFreshness } from '@/bindings/JiraFreshness.ts';
import type { JiraSettings } from '@/bindings/JiraSettings.ts';
import type { JiraWriteBack } from '@/bindings/JiraWriteBack.ts';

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
  /**
   * A warning while they are registered: the last refresh failed for a moment, they still send
   * until they run out, and it is tried again. `reason` is the server's own words.
   */
  retrying: { phrase: string; values: Record<string, string>; reason: string } | null;
};

/** Whether Jira's changes come as they happen (its webhooks) or on a timer, how often the tied projects are read, and why. */
export function webhookNote(settings: JiraSettings): WebhookNote | null {
  const webhook = settings.webhook;
  const leftOut: AtlassianNote | null =
    webhook.leftOut > 0
      ? { ok: false, phrase: 'Tied projects left out of the webhooks: {count}. Jira takes no more webhooks from one person; they read Jira every 5 minutes.', values: { count: String(webhook.leftOut) } }
      : null;
  const note = (ok: boolean, phrase: string, values: Record<string, string> = {}, reason: string | null = null): WebhookNote => ({ ok, phrase, values, reason, leftOut, retrying: null });

  if (settings.source === 'server') {
    return note(true, 'Jira Server and Data Center send no webhooks here: the tied projects read Jira every 5 minutes.');
  }

  if (settings.source === 'token') {
    return note(true, 'Jira Cloud with an API token sends no webhooks here: the tied projects read Jira every 5 minutes. Connected to Atlassian, Jira says at once what changes.');
  }

  if (settings.source !== 'atlassian') {
    return null;
  }

  switch (webhook.state) {
    case 'registered': {
      const registered = webhook.live
        ? note(true, "Jira's webhooks are registered: Jira says at once what changes in the tied projects ({projects}), and they are also checked once an hour. The webhooks are refreshed a week before they run out on {expires}.", {
            projects: String(webhook.projects),
            expires: webhook.expiresAt ?? '',
          })
        : note(true, "Jira's webhooks are registered for the tied projects ({projects}), but none of them has said anything in the last 2 hours, so the projects read Jira every 5 minutes until one does. The webhooks are refreshed a week before they run out on {expires}.", {
            projects: String(webhook.projects),
            expires: webhook.expiresAt ?? '',
          });

      // A refresh that failed for a moment is a warning, not a failure: they still send. Absent
      // when none failed, and from an older server.
      return !webhook.retrying
        ? registered
        : {
            ...registered,
            retrying: {
              phrase: 'Refreshing them failed just now: {reason}. They keep working until they run out on {expires}, and the refresh is tried again within the hour.',
              values: { expires: webhook.expiresAt ?? '' },
              reason: webhook.retrying,
            },
          };
    }
    case 'pending':
      return note(true, "Jira's webhooks are registered within a minute. Until then, the tied projects read Jira every 5 minutes.");
    case 'failed':
      return note(false, "Jira's webhooks are not working: {reason}. Until then, the tied projects read Jira every 5 minutes.", {}, webhook.error ?? '');
    default:
      return note(true, 'No project here is tied to a project of the Atlassian site, so no webhook is registered.');
  }
}

/** How one tied project is kept in step with Jira (TEAM-57). */
export function freshnessPhrase(freshness: JiraFreshness): string {
  switch (freshness) {
    case 'webhooks':
      return "Jira's webhooks say at once what changes in it, and it is also read once an hour.";
    case 'polling':
      return 'Read from Jira every 5 minutes.';
    default:
      return 'Not read from Jira by itself: it came from a file or from another site than the Jira set up here.';
  }
}

/** The first number of an issue made here in a project that only reads Jira (`SEPARATE_RANGE` on the server, TEAM-85). */
export const SEPARATE_RANGE = 100000;

/**
 * How issues made here in a tied project get their keys (TEAM-85): from Jira while changes go
 * there, otherwise from a range Jira's own numbers do not reach while they stay below it. A project
 * synced both ways whose module is switched off (no `freshness`) does not ask Jira either.
 */
export function keysNote(project: Pick<JiraWriteBack, 'on' | 'projectKey' | 'freshness'>): AtlassianNote {
  return project.on && project.freshness
    ? { ok: true, phrase: 'Issues made here get their keys from Jira.', values: {} }
    : {
        ok: true,
        phrase: 'Issues made here get keys from {first} up. Jira gives none of them while its own numbers stay below {first}, so they do not take the key of an issue made in Jira.',
        values: { first: `${project.projectKey}-${SEPARATE_RANGE}` },
      };
}

/**
 * What the settings say of Jira's issues a read left out because an issue made here has their key
 * (TEAM-85): nothing when there are none.
 */
export function clashNote(project: Pick<JiraWriteBack, 'clashes'>): { title: string; lead: string } | null {
  if (project.clashes.length === 0) {
    return null;
  }

  return {
    title: 'Not read from Jira: the key is taken here',
    lead: 'Jira gave these keys to issues of its own, but an issue made here already has each of them, so they are not read. Each read of Jira tries again; once the issue here is deleted, Jira\'s comes with the next read.',
  };
}
