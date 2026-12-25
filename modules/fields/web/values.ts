import type { CustomFieldValue } from '@/bindings/CustomFieldValue.ts';
import { currentLanguage } from '@/i18n/index.ts';

export type Value = CustomFieldValue['value'];

/** What is sent as `ext.fields` of an issue: a value for each key, null for none. */
export type Values = Record<string, Value>;

/** 1,000 and 12,500.75, as thousands are written in English. No group of them starts with a zero: 0,125 is a fraction. */
const ENGLISH_THOUSANDS = /^-?[1-9]\d{0,2}(,\d{3})+(\.\d+)?$/;

/** A text as the server keeps it: on one line, with single spaces; null when nothing is left of it. */
export function readText(typed: string): string | null {
  return typed.trim().replace(/\s+/g, ' ') || null;
}

/**
 * The number in a text, with a comma or a dot and with or without spaces in it: null for none, undefined
 * when it is not a number. A comma between thousands is one only in English: in Polish 1,000 is one.
 */
export function readNumber(typed: string): number | null | undefined {
  const written = typed.replace(/\s/g, '');
  const digits = currentLanguage() === 'en' && ENGLISH_THOUSANDS.test(written) ? written.replaceAll(',', '') : written.replace(',', '.');

  if (!digits) {
    return null;
  }

  const number = Number(digits);

  return Number.isFinite(number) ? number : undefined;
}

/**
 * What is typed, and the value it was typed over: the last one saved from this draft, if any was. `sent`
 * says that one was, and that the issue has not come back with a new value since.
 */
export type Draft<T> = { text: string; from: T | null; sent?: boolean };

/**
 * What leaving an input saves, undefined when that is nothing. As in `InlineEdit`, what is typed is
 * compared also with the value it was typed over: opening and leaving an input must not put the old
 * value back over one that came from elsewhere meanwhile. After a save `value` is the old one until the
 * issue comes back: putting that one back then is a change.
 */
export function valueToSave<T>(draft: Draft<T>, value: T | null, read: (typed: string) => T | null | undefined): T | null | undefined {
  const next = read(draft.text);

  return next === draft.from || (next === value && !draft.sent) ? undefined : next;
}

/**
 * The values a form sends, by the field's key, once this one is set; undefined when there are none. A new
 * issue has no value to take off, so there null leaves the field out; in the bulk edit null empties it,
 * and undefined leaves it as it is.
 */
export function withValue(values: Values | undefined, key: string, value: Value | undefined, bulk: boolean): Values | undefined {
  const { [key]: _, ...others } = values ?? {};
  const next = value === undefined || (value === null && !bulk) ? others : { ...others, [key]: value };

  return Object.keys(next).length > 0 ? next : undefined;
}

/** The options written one in each line. */
export function readOptions(typed: string): { name: string }[] {
  return typed.split('\n').flatMap((line) => (line.trim() ? [{ name: line.trim() }] : []));
}

/** The list with one entry a place up or down among those in use; the archived ones keep their places. */
export function moved<T extends { id: number; archived: boolean }>(all: T[], id: number, step: -1 | 1): T[] {
  const inUse = all.filter((entry) => !entry.archived);
  const index = inUse.findIndex((entry) => entry.id === id);
  const entry = inUse[index];
  const other = inUse[index + step];

  return entry && other ? all.map((one) => (one === entry ? other : one === other ? entry : one)) : all;
}
