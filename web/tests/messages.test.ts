// What the instance's administrator writes to every account or to owners (TEAM-200): the Messages card
// of the Organizations tab (`src/views/settings-messages.tsx`), in both languages.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The router listens to the browser when it loads; choosing a language reloads the page.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/', search: '', reload: () => undefined },
});

const { Letters, MessageRow } = await import('../src/views/settings-messages.tsx');
const { setLanguage } = await import('../src/i18n/index.ts');

const about = { subjectPl: 'Nowy regulamin', subjectEn: 'New <terms>' };

function shown(element: Parameters<typeof render>[0], language: 'en' | 'pl' = 'en'): string {
  setLanguage(language);
  const html = render(element);
  setLanguage('en');

  return html.replaceAll('\u00a0', ' ');
}

const row = (extra: object = {}, language: 'en' | 'pl' = 'en') =>
  shown(h(MessageRow, { message: { id: 1, audience: 'accounts', ...about, createdAt: '2027-01-04T09:00:00.000Z', sent: 5, waiting: 2, undelivered: 1, ...extra } as never }), language);

test('a message says whom it was for, how many it was sent to and how many it did not reach', () => {
  assert.match(row(), /<strong>New &lt;terms&gt;<\/strong>.*All accounts · 4 Jan 2027.*sent: 5 · waiting: 2 · not delivered: 1/);
  assert.match(row({ audience: 'owners' }), /Owners of all organizations/);
  assert.match(row({ audience: 'organization', organization: 'Other company' }), /Owners of Other company/);
  assert.match(row({ audience: 'organization' }), /Owners of an organization deleted since/);
  assert.match(row({}, 'pl'), /<strong>Nowy regulamin<\/strong>.*Wszystkie konta · 4 sty 2027.*wysłano: 5 · czeka: 2 · nie dotarło: 1/);
});

test('the preview shows both letters as the server composed them, closed off from the page, and how many accounts get them', () => {
  const letters = [
    { language: 'pl', subject: 'Nowy regulamin', html: '<p>Dzień dobry</p>' },
    { language: 'en', subject: 'New terms', html: '<p>Hello</p>' },
  ];
  const one = shown(h(Letters, { preview: { recipients: 1, letters } }));
  assert.match(one, /It goes to 1 account,/);
  assert.match(one, /In Polish.*Nowy regulamin.*sandbox="" srcDoc="&lt;p&gt;Dzień dobry&lt;\/p&gt;".*In English.*New terms.*srcDoc="&lt;p&gt;Hello/);

  for (const [recipients, words] of [[1, '1 konto'], [3, '3 konta'], [12, '12 kont']] as const) {
    assert.match(shown(h(Letters, { preview: { recipients, letters } }), 'pl'), new RegExp(`Pójdzie na ${words},`));
  }
});
