// Settings → E-mail while mail stands still (TEAM-179): since when, why, and what to do about it
// where the cause says it (`src/views/settings-mail.tsx`).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The views pull in the shared controls and the router, which listen to the browser when they load.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { hash: '', pathname: '/settings/mail', search: '' },
});

const { TroubleNote } = await import('../src/views/settings-mail.tsx');
const { formatDateTime } = await import('../src/i18n/index.ts');
const { pl } = await import('../src/i18n/pl.ts');

type Trouble = Parameters<typeof TroubleNote>[0]['trouble'];
type Transport = Parameters<typeof TroubleNote>[0]['transport'];

const since = '2026-12-22T10:00:00.000Z';
const note = (cause: Trouble['cause'], said = 'Resend did not send the message: API key is invalid', transport: Transport = 'resend') =>
  render(h(TroubleNote, { trouble: { cause, said, since }, transport }));

test('the note says since when and what Resend said, whatever the cause', () => {
  for (const cause of ['key', 'sender', 'connection', 'other'] as const) {
    const html = note(cause);
    assert.ok(html.includes(`No mail has gone out since ${formatDateTime(since)}.`), html);
    assert.ok(html.includes('Resend did not send the message: API key is invalid'), html);
    assert.ok(html.includes('This note goes away once a mail gets through'), html);
  }
});

test('a refused key, a domain that is not verified and no connection each say what to do', () => {
  const advice = {
    key: 'Create a new key in Resend → API Keys, paste it below and save.',
    sender: 'Verify the sender’s domain in Resend → Domains, or change the sender to an address in a domain verified there.',
    connection: 'Check that the server TeamHub runs on is connected to the internet and that no firewall keeps it from reaching Resend.',
  };

  for (const [cause, text] of Object.entries(advice)) {
    assert.ok(note(cause as Trouble['cause']).includes(text), cause);
    assert.ok(pl[text], `Polish for: ${text}`);
    assert.ok(!note('other').includes(text), 'a cause nobody knows gets no advice');
  }
});

test('an SMTP server’s trouble comes with what the server said and no advice about Resend', () => {
  for (const cause of ['key', 'sender', 'connection', 'encryption', 'other'] as const) {
    const html = note(cause, 'The mail server refused the sign-in: 535 5.7.8 Wrong user name or password', 'smtp');
    assert.ok(html.includes('The mail server refused the sign-in: 535 5.7.8 Wrong user name or password'), html);
    assert.ok(!html.includes('Resend'), html);
  }
});
