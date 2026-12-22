// A row of Settings → Limits (`src/views/settings-limits.tsx`): a whole number as it is, and the
// default storage quota in gigabytes, with the decimals of the interface's language, while the
// server speaks bytes.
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
