import type { Worklog } from '../../bindings/Worklog.ts';

export type TimeEntry = Worklog & { projectId: number; projectKey: string; key: string; summary: string; billableMinutes: number };
export type Period = { userId: number; projectId: number; state: 'submitted' | 'approved' | 'locked' | 'rejected' };
export type WeekData = { logs: TimeEntry[]; periods: Period[] };
export type Action = 'submit' | 'withdraw' | 'approve' | 'reject' | 'lock' | 'reopen';
export type Scope = 'mine' | 'team' | 'filter';

export function availableActions(state: Period['state'] | undefined, own: boolean, admin: boolean): Action[] {
  if (!state || state === 'rejected') return own ? ['submit'] : [];
  if (state === 'submitted') return own ? ['withdraw'] : admin ? ['approve', 'reject'] : [];
  if (!admin || own) return [];
  return state === 'approved' ? ['lock', 'reopen'] : ['reopen'];
}

const formatters = new Map<string, Intl.DateTimeFormat>();
export function logDay(value: string, zone = Intl.DateTimeFormat().resolvedOptions().timeZone) {
  const date = new Date(value);
  if (!Number.isFinite(date.getTime())) return '';
  if (value.length === 10) return value;
  let calendar = formatters.get(zone);
  if (!calendar) {
    calendar = new Intl.DateTimeFormat('sv-SE', { timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit' });
    formatters.set(zone, calendar);
  }
  return calendar.format(date);
}

export function visibleLogs(logs: TimeEntry[], scope: Scope, keys: Set<string>, user: number) {
  if (scope === 'filter') return logs.filter((log) => keys.has(log.key));
  if (scope === 'mine') return logs.filter((log) => log.userId === user);
  return logs;
}
