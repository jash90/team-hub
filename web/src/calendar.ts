/** The viewer's calendar day, for fields that carry no time or time zone. */
export function localDay(now = new Date()): string {
  return new Date(Date.UTC(now.getFullYear(), now.getMonth(), now.getDate())).toISOString().slice(0, 10);
}

/** Advance a calendar date independently of daylight saving changes. */
export function addDays(day: string, count: number): string {
  const date = new Date(`${day}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() + count);

  // A date input can temporarily contain a year outside the four-digit API range.
  if (!Number.isFinite(date.getTime()) || date.getUTCFullYear() > 9999 || date.getUTCFullYear() < 1) {
    return '';
  }

  return date.toISOString().slice(0, 10);
}
