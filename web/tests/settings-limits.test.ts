// A row of Settings → Limits (`src/views/settings-limits.tsx`): a whole number as it is, and the
// default storage quota in gigabytes, with the decimals of the interface's language, while the
// server speaks bytes; an organization's own limit, and what a full organization is told.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The views pull in the router, which listens to the browser when it loads; choosing a language
// reloads the page.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/settings/limits', search: '', reload: () => undefined },
});

const { GIGABYTES, KnobRow } = await import('../src/views/settings-limits.tsx');
const { setLanguage } = await import('../src/i18n/index.ts');
const { translateServer } = await import('../src/i18n/server.ts');

const GB = 1024 ** 3;
const range = { min: 100 * 1024 ** 2, max: 1024 ** 5 };
const quota = (value: number, byDefault = 5 * GB) =>
  render(h(KnobRow, { name: 'orgQuotaBytes', label: 'Quota', hint: 'Hint.', unit: GIGABYTES, limit: { value, default: byDefault, custom: value !== byDefault, ...range }, onSaved: () => undefined }))
    // Sizes keep their number and unit together with a no-break space.
    .replaceAll('\u00a0', ' ');

test('the default storage quota shows in gigabytes, with a point in English and a comma in Polish', () => {
  const english = quota(1.5 * GB);
  assert.match(english, /inputMode="decimal" value="1\.5"/);
  assert.match(english, /Hint\. Default 5 GB; from 100 MB to 1 PB\./);
  assert.match(english, />Default<\/button>/);

  setLanguage('pl');
  const polish = quota(1.5 * GB, 2.5 * GB);
  setLanguage('en');
  assert.match(polish, /inputMode="decimal" value="1,5"/);
  assert.match(polish, /Hint\. Domyślnie 2,5 GB; od 100 MB do 1 PB\./);
});

test('a quota the field rounds, or one outside the range from the environment, waits unchanged', () => {
  // 5,000,000,000 bytes read as 4.66 GB: saving the field as it came would change them.
  for (const [bytes, shown] of [[5_000_000_000, '4.66'], [50 * 1024 ** 2, '0.05']] as const) {
    const html = quota(bytes, bytes);
    assert.match(html, new RegExp(`value="${shown.replace('.', '\\.')}"`));
    assert.match(html, /<button[^>]*type="submit"[^>]*disabled=""/);
    assert.doesNotMatch(html, />Default<\/button>/);
  }
});

test('a limit that counts things stays a whole number', () => {
  const html = render(h(KnobRow, { name: 'maxSteps', label: 'Steps', hint: 'Hint.', limit: { value: 6, default: 6, custom: false, min: 1, max: 30 }, onSaved: () => undefined }));

  assert.match(html, /inputMode="numeric" value="6"/);
  assert.match(html, /Default 6; from 1 to 30\./);
});

const people = (value: number, custom: boolean, orgId?: number) =>
  render(h(KnobRow, { name: 'people', label: 'People', hint: '0 means no limit.', limit: { value, default: 0, custom, min: 0, max: 1_000_000 }, orgId, onSaved: () => undefined }));

test('an organization may keep the default as its own limit, and give its own back', () => {
  const save = /<button[^>]*type="submit"[^>]*disabled=""/;

  // Saved as it is, no limit stays when the instance gets a default.
  assert.doesNotMatch(people(0, false, 2), save);
  assert.doesNotMatch(people(0, false, 2), />Default<\/button>/);
  assert.match(people(0, true, 2), save);
  assert.match(people(0, true, 2), />Default<\/button>/);
  assert.match(people(0, false), save, 'the instance has nothing to keep it from');
});

test('a full organization is refused in the language of the interface', () => {
  const refusals = [
    ['This organization has reached its limit of people (5), set by the administrator of this instance. Its owner can deactivate somebody who has left, or ask the administrator to raise the limit', /^Ta organizacja osiągnęła limit osób \(5\), .* albo poprosić administratora o większy limit$/],
    ['This organization has reached its limit of projects (3), archived ones included, set by the administrator of this instance. Its owner can delete a project it no longer needs, or ask the administrator to raise the limit', /^Ta organizacja osiągnęła limit projektów \(3\), .* albo poprosić administratora o większy limit$/],
    ['The limit of people is a whole number from 0 to 1000000', /^Limit osób: liczba całkowita od 0 do 1000000$/],
  ] as const;

  setLanguage('pl');
  const polish = refusals.map(([english]) => translateServer(english));
  setLanguage('en');
  refusals.forEach(([, expected], index) => assert.match(polish[index], expected));
});
