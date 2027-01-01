import type { IssueRow } from '../../bindings/IssueRow.ts';
import type { Worklog } from '../../bindings/Worklog.ts';
import { addDays } from '../../calendar.ts';

export type Plan = { projectId: number; capacityMinutes: number | null; responseMinutes: number | null; opens: number; closes: number; holidays: string[] };
export type Detail = {
  key: string; estimate: number | null; decision: string | null; resume: string | null; response: string | null;
  requests: { id: number; customer: string; source: string }[];
  pauses: [string, string | null][]; blocks: number[]; work: Pick<Worklog, 'startedAt' | 'minutes' | 'userId'>[];
};
export type Item = IssueRow & Detail;
export type Data = { rows: Detail[]; plans: Plan[] };

export function queueState(row: Pick<Detail, 'decision' | 'resume'>, now: number) {
  if (row.decision === 'snoozed' && row.resume && Date.parse(row.resume) <= now) return 'open';
  return row.decision ?? 'open';
}

export function customers(requests: Detail['requests']) {
  return new Set(requests.map(({ customer }) => customer.trim().toLowerCase())).size;
}

// The project's business hours are UTC. Pauses are disjoint by construction.
export function elapsed(start: string, end: number, plan: Plan, pauses: Detail['pauses']) {
  const from = Date.parse(start);
  const intervals = pauses.map(([a, b]) => [Date.parse(a), b ? Date.parse(b) : end] as const);
  const holidays = new Set(plan.holidays);
  let total = 0;
  for (let day = Math.floor(from / 86400000) * 86400000; day < end; day += 86400000) {
    const date = new Date(day);
    if ([0, 6].includes(date.getUTCDay()) || holidays.has(date.toISOString().slice(0, 10))) continue;
    const a = Math.max(from, day + plan.opens * 3600000);
    const b = Math.min(end, day + plan.closes * 3600000);
    if (b <= a) continue;
    total += b - a;
    for (const [left, right] of intervals) total -= Math.max(0, Math.min(b, right) - Math.max(a, left));
  }
  return Math.floor(total / 60000);
}

export function weekOf(date: string) {
  const day = new Date(date + 'T00:00:00Z').getUTCDay();
  return addDays(date, -((day + 6) % 7));
}

export function deadlineAxis(items: Pick<Item, 'dueDate'>[]) {
  const dates = items.flatMap(({ dueDate }) => dueDate && Number.isFinite(Date.parse(dueDate)) ? [dueDate] : []).sort();
  if (!dates.length) return null;
  const first = dates[0], last = dates[dates.length - 1];
  const span = Date.parse(last) - Date.parse(first);
  return { first, last, position: (day: string) => span ? (Date.parse(day) - Date.parse(first)) / span * 100 : 50 };
}

export function timesheet(items: Item[], monday: string, timeZone?: string) {
  const calendar = new Intl.DateTimeFormat('sv-SE', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' });
  const days = Array.from({ length: 7 }, (_, index) => addDays(monday, index));
  const groups = new Map<string, { user: number | null; project: string; minutes: number[] }>();
  for (const item of items) {
    for (const log of item.work) {
      const date = new Date(log.startedAt);
      if (!Number.isFinite(date.getTime())) continue;
      const index = days.indexOf(log.startedAt.length === 10 ? log.startedAt : calendar.format(date));
      if (index < 0) continue;
      const key = item.projectKey + '/' + log.userId;
      const row = groups.get(key) ?? { user: log.userId, project: item.projectKey, minutes: Array(7).fill(0) };
      row.minutes[index] += log.minutes;
      groups.set(key, row);
    }
  }
  return { days, groups: [...groups.values()] };
}

export function csv(rows: (string | number)[][]) {
  return rows.map((row) => row.map((cell) => {
    const text = String(cell);
    return '"' + (/^\s*[=+@-]/.test(text) ? "'" : '') + text.replaceAll('"', '""') + '"';
  }).join(',')).join('\r\n');
}

export function workload(items: Item[]) {
  const open = items.filter((item) => !item.resolvedAt);
  return {
    minutes: open.reduce((sum, item) => sum + (item.estimate ?? 0), 0),
    points: open.reduce((sum, item) => sum + (item.points ?? 0), 0),
    missing: open.filter((item) => item.estimate === null).length,
  };
}
