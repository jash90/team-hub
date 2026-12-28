import type { AuditEntry } from '../bindings/AuditEntry.ts';
import type { AuditKind } from '../bindings/AuditKind.ts';
import { nameShown } from '../components/ui/avatar.tsx';
import { formatDateTime, formatSize, t } from '../i18n/index.ts';

/**
 * What each kind of entry of the audit log says (TEAM-63), with `{target}` for what it was done
 * to. English here, Polish in `i18n/pl.ts`; a kind the server adds without words here does not
 * type-check.
 */
export const AUDIT_KINDS: Record<AuditKind, string> = {
  'org.renamed': 'Renamed the organization: {target}',
  'org.founded': 'Founded the organization: {target}',
  'org.quota_changed': 'Changed the storage quota: {target}',
  'storage.defaults_changed': 'Changed the limits per file and per run of test run files for the whole instance',
  'org.exported': 'Asked for an archive of the organization’s data',
  'org.deletion_requested': 'Asked to delete the organization: {target}',
  'org.deletion_cancelled': 'Kept the organization instead of deleting it: {target}',
  'org.suspended': 'Suspended the organization: {target}',
  'org.restored': 'Restored the organization: {target}',
  'member.added': 'Added a person: {target}',
  'member.role_changed': 'Changed the role in the organization: {target}',
  'member.instance_role_changed': 'Changed the role on the instance: {target}',
  'member.deactivated': 'Switched a person off: {target}',
  'member.activated': 'Switched a person on: {target}',
  'member.removed': 'Removed from the organization: {target}',
  'member.left': 'Left the organization',
  'member.suspended': 'Suspended the account: {target}',
  'member.restored': 'Restored the account: {target}',
  'member.joined_sso': 'Joined through the company sign-in: {target}',
  'member.sso_connected': 'Connected a company account: {target}',
  'member.sso_disconnected': 'Disconnected a company account: {target}',
  'member.password_used': 'Signed in with a password, though members need a company account: {target}',
  'member.password_link_sent': 'Sent a link to set a new password: {target}',
  'member.password_link_withdrawn': 'Withdrew a link to set a new password: {target}',
  'invitation.sent': 'Sent an invitation: {target}',
  'invitation.withdrawn': 'Withdrew an invitation: {target}',
  'invitation.accepted': 'Accepted the invitation',
  'invitation.declined': 'Declined an invitation: {target}',
  'join_request.approved': 'Accepted a request to join: {target}',
  'join_request.rejected': 'Declined a request to join: {target}',
  'join_code.renewed': 'Made a new join code',
  'settings.changed': 'Changed settings: {target}',
  'secret.set': 'Set a key: {target}',
  'secret.rotated': 'Replaced a key: {target}',
  'secret.removed': 'Removed a key: {target}',
  'secret.handed': 'Handed a key to a runner: {target}',
  'api_token.created': 'Created an API token: {target}',
  'api_token.revoked': 'Revoked an API token: {target}',
  'runner_credential.created': 'Created a runner’s credential: {target}',
  'runner_credential.changed': 'Changed whether a runner’s credential takes agent runs: {target}',
  'runner_credential.revoked': 'Revoked a runner’s credential: {target}',
  'atlassian.connected': 'Connected the organization to Atlassian: {target}',
  'atlassian.site_chosen': 'Chose the Atlassian site: {target}',
  'atlassian.disconnected': 'Disconnected the organization from Atlassian: {target}',
  'atlassian.broken': 'The connection to Atlassian stopped working',
  'github.connected': 'Connected a GitHub installation: {target}',
  'github.disconnected': 'Disconnected a GitHub installation: {target}',
  'github.uninstalled': 'A GitHub installation was removed on GitHub: {target}',
  'module.switched': 'Switched a module for the whole instance: {target}',
  'org.module_switched': 'Switched a module for this organization: {target}',
  'org.limits_changed': 'Changed the limits of the organization: {target}',
  'org.sso_changed': 'Changed the identity provider of the organization: {target}',
  'org.sso_removed': 'Removed the identity provider of the organization: {target}',
  'org.sso_tested': 'Tested the identity provider of the organization: {target}',
  'org.domain_proven': 'Proved a domain of the organization: {target}',
  'org.domain_removed': 'Gave up a domain of the organization: {target}',
  'project.created': 'Created a project: {target}',
  'project.updated': 'Changed the settings of a project: {target}',
  'project.deleted': 'Deleted a project: {target}',
  'project.status_added': 'Added a status: {target}',
  'project.status_changed': 'Changed a status: {target}',
  'project.status_deleted': 'Deleted a status: {target}',
  'project.type_added': 'Added an issue type: {target}',
  'project.type_changed': 'Changed an issue type: {target}',
  'project.type_deleted': 'Deleted an issue type: {target}',
  'project.component_added': 'Added a component: {target}',
  'project.component_changed': 'Changed a component: {target}',
  'project.component_deleted': 'Deleted a component: {target}',
  'project.member_set': 'Set the role in the project: {target}',
  'project.member_removed': 'Removed from the project: {target}',
  'project.transitions_changed': 'Changed the transitions of the workflow',
  'project.module_switched': 'Switched a module in the project: {target}',
  'project.storage_limits_changed': 'Changed the storage limits of a project: {target}',
};

/** The groups of kinds the log can be narrowed to: a group is the part of a kind before its dot. */
export const AUDIT_GROUPS: { value: string; label: string }[] = [
  { value: 'member', label: 'People' },
  { value: 'invitation', label: 'Invitations' },
  { value: 'join_request', label: 'Requests to join' },
  { value: 'join_code', label: 'Join code' },
  { value: 'org', label: 'Organization' },
  { value: 'settings', label: 'Settings' },
  { value: 'secret', label: 'Keys' },
  { value: 'api_token', label: 'API tokens' },
  { value: 'runner_credential', label: 'Runner credentials' },
  { value: 'atlassian', label: 'Atlassian' },
  { value: 'github', label: 'GitHub' },
  { value: 'module', label: 'Modules' },
  { value: 'storage', label: 'Storage' },
  { value: 'project', label: 'Projects' },
];

/** What an entry says happened, in the reader's language. */
export function auditSummary(entry: AuditEntry): string {
  return t(AUDIT_KINDS[entry.kind] ?? entry.kind, { target: nameShown(entry.targetLabel) || '—' });
}

/** Who did it: a person, or a system, or the administrator of the instance. */
export function auditActor(entry: AuditEntry): string {
  if (entry.actorName) {
    return nameShown(entry.actorName);
  }

  switch (entry.actorLabel) {
    case 'instance':
      return t('The administrator of this instance');
    case 'invited':
      return t('The invited person');
    case null:
    case undefined:
    case '':
      return t('Nobody (automatic)');
    default:
      return entry.actorLabel;
  }
}

function shown(value: unknown): string {
  if (value === null || value === undefined || value === '') {
    return '—';
  }

  if (typeof value === 'boolean') {
    return value ? t('yes') : t('no');
  }

  if (Array.isArray(value)) {
    return value.length === 0 ? '—' : value.map(shown).join(', ');
  }

  if (typeof value === 'object') {
    return JSON.stringify(value);
  }

  return String(value);
}

function quota(value: unknown): string {
  return typeof value === 'number' ? formatSize(value) : t('Default');
}

function isChange(value: unknown): value is { from: unknown; to: unknown } {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && 'from' in value && 'to' in value;
}

/** What a field of an entry's changes is called: its own name, but for the switches of single sign-on (TEAM-220). */
function fieldShown(kind: AuditKind, field: string): string {
  if (kind !== 'org.sso_changed') {
    return field;
  }

  switch (field) {
    case 'enabled':
      return t('Sign-in with a company account');
    case 'jit':
      return t('Joining from there without an invitation');
    case 'required':
      return t('Company account only');
    default:
      return field;
  }
}

/**
 * What changed, one line per field: `role: member → owner`. The changes of a save (`changes`)
 * are listed field by field, a field of names by what happened to them; a switch says on or off.
 */
export function auditDetails(entry: AuditEntry): string[] {
  const lines: string[] = [];

  for (const [key, value] of Object.entries(entry.detail ?? {})) {
    if (key === 'changes' && typeof value === 'object' && value !== null) {
      for (const [field, change] of Object.entries(value)) {
        if (isChange(change)) {
          lines.push(`${fieldShown(entry.kind, field)}: ${shown(change.from)} → ${shown(change.to)}`);
        } else if (typeof change === 'object' && change !== null && !Array.isArray(change)) {
          // Names grouped by what happened to them: the variables of a project's tests.
          for (const [what, names] of Object.entries(change)) {
            lines.push(`${field} ${what}: ${shown(names)}`);
          }
        } else {
          lines.push(`${field}: ${shown(change)}`);
        }
      }
    } else if (key === 'quota' && isChange(value)) {
      // Bytes, or none for the instance's default.
      lines.push(`${t('Quota')}: ${quota(value.from)} → ${quota(value.to)}`);
    } else if ((key === 'maxFile' || key === 'maxRun') && isChange(value)) {
      // What one file of a test run, or one run, may take: bytes, or none for the instance's default.
      lines.push(`${key === 'maxFile' ? t('Limit per file') : t('Limit per run')}: ${quota(value.from)} → ${quota(value.to)}`);
    } else if (key === 'deleteAfter' && typeof value === 'string') {
      lines.push(`${t('To be deleted after')}: ${formatDateTime(value)}`);
    } else if (key === 'reason' && entry.kind === 'org.suspended' && typeof value === 'string') {
      lines.push(t('Reason: {reason}', { reason: value }));
    } else if (key === 'enabled' && typeof value === 'boolean') {
      lines.push(value ? t('switched on') : t('switched off'));
    } else if (isChange(value)) {
      lines.push(`${key}: ${shown(value.from)} → ${shown(value.to)}`);
    } else if (value !== null && value !== undefined) {
      lines.push(`${key}: ${shown(value)}`);
    }
  }

  if (entry.project) {
    lines.unshift(`${t('Project')}: ${entry.project}`);
  }

  return lines;
}
