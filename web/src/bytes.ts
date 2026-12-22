/**
 * Sizes of files as people read them (TEAM-63): the storage an organization uses against its
 * quota, the free disk of the instance. Powers of 1024, written with the units people know
 * (KB, MB, GB, TB), as the server's quotas are counted. This file imports nothing, so a test
 * loads it as it is.
 */

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'] as const;
const GB = 1024 ** 3;
const MB = 1024 ** 2;

/** `bytes` in the largest unit it fills at least once, with at most `decimals` decimals: "1.5 GB". */
export function formatBytes(bytes: number, locale = 'en-GB', decimals = 1): string {
  let value = Math.max(0, bytes);
  let unit = 0;

  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }

  const number = new Intl.NumberFormat(locale, { maximumFractionDigits: unit === 0 ? 0 : decimals, useGrouping: false }).format(value);

  return `${number} ${UNITS[unit]}`;
}

/** Bytes as gigabytes with at most two decimals, for a field that asks for gigabytes: "1.5", in Polish "1,5". */
export function bytesToGb(bytes: number, locale = 'en-GB'): string {
  return new Intl.NumberFormat(locale, { maximumFractionDigits: 2, useGrouping: false }).format(bytes / GB);
}

/** Bytes as whole megabytes with at most two decimals, for a field that asks for megabytes. */
export function bytesToMb(bytes: number): string {
  return String(Math.round((bytes / MB) * 100) / 100);
}

function unitsToBytes(text: string, unit: number): number | null {
  const trimmed = text.trim().replace(',', '.');

  if (!/^\d+(\.\d{1,2})?$/.test(trimmed)) {
    return null;
  }

  return Math.round(Number(trimmed) * unit);
}

/**
 * What a person typed into a field of gigabytes, in bytes: a number of 0 or more, with a dot or
 * a comma before at most two decimals, as the field shows it. `null` when it is not one: "1,000"
 * may mean a thousand as well as one.
 */
export function gbToBytes(text: string): number | null {
  return unitsToBytes(text, GB);
}

/** The same for a field of megabytes. */
export function mbToBytes(text: string): number | null {
  return unitsToBytes(text, MB);
}

/**
 * A limit a person may leave empty (a project's limits): `null` for an empty field, which means
 * none of its own, the bytes of a number, `undefined` for anything else, which cannot be saved.
 */
export function optionalBytes(text: string, toBytes: (text: string) => number | null): number | null | undefined {
  if (text.trim() === '') {
    return null;
  }

  return toBytes(text) ?? undefined;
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
