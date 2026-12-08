/**
 * Sizes of files as people read them (TEAM-63): the storage an organization uses against its
 * quota, the free disk of the instance. Powers of 1024, written with the units people know
 * (KB, MB, GB, TB), as the server's quotas are counted. This file imports nothing, so a test
 * loads it as it is.
 */

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'] as const;
const GB = 1024 ** 3;

/** `bytes` in the largest unit it fills at least once, with at most one decimal: "1.5 GB". */
export function formatBytes(bytes: number, locale = 'en-GB'): string {
  let value = Math.max(0, bytes);
  let unit = 0;

  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }

  const number = new Intl.NumberFormat(locale, { maximumFractionDigits: unit === 0 ? 0 : 1, useGrouping: false }).format(value);

  return `${number} ${UNITS[unit]}`;
}

/** Bytes as whole gigabytes with at most two decimals, for a field that asks for gigabytes. */
export function bytesToGb(bytes: number): string {
  return String(Math.round((bytes / GB) * 100) / 100);
}

/**
 * What a person typed into a field of gigabytes, in bytes: a number of 0 or more, with a dot or
 * a comma before the decimals. `null` when it is not one.
 */
export function gbToBytes(text: string): number | null {
  const trimmed = text.trim().replace(',', '.');

  if (!/^\d+(\.\d+)?$/.test(trimmed)) {
    return null;
  }

  return Math.round(Number(trimmed) * GB);
}

/**
 * Whether saving `bytes` as an organization's quota changes anything: a value other than its
 * quota, or its quota while that is still the instance's default, which then stays when the
 * default changes.
 */
export function changesQuota(storage: { quotaBytes: number; customQuota: boolean }, bytes: number | null): boolean {
  return bytes !== null && (!storage.customQuota || bytes !== storage.quotaBytes);
}

/** How full a quota is, from 0 to 1; past it counts as full. */
export function share(used: number, quota: number): number {
  if (quota <= 0) {
    return used > 0 ? 1 : 0;
  }

  return Math.min(1, Math.max(0, used / quota));
}
