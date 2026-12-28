// Settings → E-mail (TEAM-185): what the form sends with either way mail goes out, when it asks for
// the SMTP password again, and what it shows (`src/mail.ts`, `src/views/settings-mail.tsx`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The views pull in the shared controls and the router, which listen to the browser when they load.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { hash: '', pathname: '/settings/mail', search: '', origin: 'https://hub.example' },
});

const { mailForm, mailPatch, passwordFor, withSecurity } = await import('../src/mail.ts');
const { MailFields } = await import('../src/views/settings-mail.tsx');
const { WithoutMail } = await import('../src/components/without-mail.tsx');
const { pl } = await import('../src/i18n/pl.ts');

type Settings = Parameters<typeof mailPatch>[1];
type Form = Parameters<typeof mailPatch>[0];

const fresh: Settings = {
  ready: false,
  keyHint: null,
  from: '',
  baseUrl: 'https://hub.example',
  webhookHint: null,
  webhookUrl: 'https://hub.example/api/mail/resend',
  suppressed: [],
  trouble: null,
  transport: 'resend',
  smtp: null,
};
const server = { host: 'smtp.example.com', port: 587, security: 'starttls' as const, username: 'teamhub' };
const from = 'TeamHub <hello@example.com>';
const resend: Settings = { ...fresh, ready: true, keyHint: '…1234', from };
const smtp: Settings = { ...resend, transport: 'smtp', smtp: { ...server, passwordStored: true } };
const typed = (settings: Settings, changes: Partial<Form>): Form => ({ ...mailForm(settings), ...changes });

test('nothing is sent when nothing changed, whichever way mail goes out', () => {
  for (const settings of [fresh, resend, smtp, { ...smtp, smtp: { ...server, security: 'none' as const, port: 25, username: '', passwordStored: false } }]) {
    assert.deepEqual(mailPatch(mailForm(settings), settings), {});
  }

  assert.deepEqual(mailPatch(typed(smtp, { host: ' SMTP.example.com. ', username: ' teamhub ', from: `${from} ` }), smtp), {}, 'as the server stores it');
});

test('switching sends the choice alone when the other way is set up already', () => {
  const both: Settings = { ...resend, smtp: { ...server, passwordStored: true } };

  assert.deepEqual(mailPatch(typed(both, { transport: 'smtp' }), both), { transport: 'smtp' });
  assert.deepEqual(mailPatch(typed(smtp, { transport: 'resend' }), smtp), { transport: 'resend' });
});

test('what was typed for the way that is not chosen is not sent', () => {
  const form = typed(resend, { apiKey: 're_new', webhookSecret: 'whsec_new', ...server, port: '587', password: 'secret' });

  assert.deepEqual(mailPatch(form, resend), { apiKey: 're_new', webhookSecret: 'whsec_new' });
  assert.deepEqual(mailPatch({ ...form, transport: 'smtp' }, resend), { transport: 'smtp', smtp: { ...server, password: 'secret' } });
});

test('a password goes with its server and is left out when it stays', () => {
  assert.deepEqual(mailPatch(typed(smtp, { password: ' new one ' }), smtp), { smtp: { ...server, password: ' new one ' } });
  assert.deepEqual(mailPatch(typed(smtp, { security: 'tls' }), smtp), { smtp: { ...server, security: 'tls' } }, 'encrypted either way, so it stays');
  assert.deepEqual(mailPatch(typed(smtp, { username: '', password: 'typed before' }), smtp), { smtp: { ...server, username: '' } }, 'nobody signs in');
  assert.deepEqual(
    mailPatch(typed(smtp, { security: 'none', port: '25', password: 'typed before' }), smtp),
    { smtp: { host: server.host, port: 25, security: 'none', username: '' } },
    'neither the user name nor the password leaves without encryption',
  );
});

test('the password is asked for again once it would go to another server, port or user', () => {
  assert.equal(passwordFor(mailForm(smtp), smtp.smtp), 'stored');
  assert.equal(passwordFor(typed(smtp, { security: 'tls', host: 'SMTP.EXAMPLE.COM' }), smtp.smtp), 'stored', 'the same server');

  for (const moved of [{ host: 'smtp.example.org' }, { port: '465' }, { username: 'somebody' }]) {
    assert.equal(passwordFor(typed(smtp, moved), smtp.smtp), 'elsewhere', JSON.stringify(moved));
  }

  assert.equal(passwordFor(typed(fresh, { username: 'teamhub' }), null), 'new');
  assert.equal(passwordFor(typed(smtp, { username: ' ' }), smtp.smtp), 'none');
  assert.equal(passwordFor(typed(smtp, { security: 'none' }), smtp.smtp), 'none');
});

test('the port follows the encryption, but not over one that was typed', () => {
  assert.equal(mailForm(fresh).port, '587');
  assert.equal(withSecurity(mailForm(fresh), 'tls').port, '465');
  assert.equal(withSecurity(withSecurity(mailForm(fresh), 'tls'), 'none').port, '25');
  assert.equal(withSecurity(typed(fresh, { port: '' }), 'tls').port, '465');
  assert.equal(withSecurity(typed(fresh, { port: '2525' }), 'tls').port, '2525');
});

const fields = (settings: Settings, changes: Partial<Form> = {}) => render(h(MailFields, { form: typed(settings, changes), settings, onChange: () => undefined }));
/** The `<input>` of the field called `label`. */
const input = (html: string, label: string): string => html.match(new RegExp(`<span class="field-label">${label}</span><input([^>]*)>`))?.[1] ?? '';

test('the screen shows the fields of the way that is chosen, and when each fits', () => {
  const [byResend, bySmtp] = [fields(resend), fields(smtp)];

  for (const html of [byResend, bySmtp]) {
    assert.ok(html.includes('Fits when you have an account at Resend') && html.includes('Fits when your company has a mail server'), html);
    assert.ok(!/default|recommend|better/i.test(html), 'neither is called the better one');
  }

  assert.ok(input(byResend, 'Resend API key') && input(byResend, 'Resend webhook signing secret') && !input(byResend, 'Server'), byResend);
  assert.ok(input(bySmtp, 'Server').includes('value="smtp.example.com"') && input(bySmtp, 'Port').includes('value="587"') && !input(bySmtp, 'Resend API key'), bySmtp);
  assert.ok(byResend.includes('An address in a domain verified in Resend') && !bySmtp.includes('verified in Resend'), 'each asks for a sender it takes');
  assert.ok(bySmtp.includes('An address this server lets you send from'), bySmtp);
});

test('the stored password never shows, and a changed server says why it is asked for again', () => {
  const stored = fields(smtp);
  assert.ok(input(stored, 'Password').includes('value=""') && !input(stored, 'Password').includes('required'), stored);
  assert.ok(stored.includes('A password is stored, encrypted. Leave blank to keep it.'), stored);

  const moved = fields(smtp, { host: 'smtp.example.org' });
  assert.ok(input(moved, 'Password').includes('required'), moved);
  assert.ok(moved.includes('The stored password is for teamhub at smtp.example.com, port 587, and is sent nowhere else.'), moved);

  assert.ok(input(fields(fresh, { transport: 'smtp', username: 'teamhub' }), 'Password').includes('required'));

  const open = fields(smtp, { security: 'none' });
  assert.ok(input(open, 'Password').includes('disabled') && input(open, 'User name').includes('disabled') && open.includes('Saving this forgets the stored password.'), open);
});

test('the list of what works differently without mail names the way back in', () => {
  const html = render(h(WithoutMail));

  assert.ok(html.includes('<code>team-hub reset-password &lt;e-mail&gt;</code>'), html);
  assert.ok(readFileSync(new URL('../src/views/auth.tsx', import.meta.url), 'utf8').includes('team-hub reset-password &lt;e-mail&gt;'), 'the same command as at /forgot');
});

test('every phrase of the screen has Polish', () => {
  const sources = ['../src/views/settings-mail.tsx', '../src/components/without-mail.tsx'].map((path) => readFileSync(new URL(path, import.meta.url), 'utf8')).join('\n');
  const phrases = [...sources.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);

  assert.ok(phrases.length > 40);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), []);
});
