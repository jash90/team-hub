// Settings → E-mail while mail stands still (TEAM-179): since when, why, and what to do about it
// where the cause says it (`src/views/settings-mail.tsx`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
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
type Security = Parameters<typeof TroubleNote>[0]['security'];

const since = '2026-12-22T10:00:00.000Z';
const note = (cause: Trouble['cause'], said = 'Resend did not send the message: API key is invalid', transport: Transport = 'resend', security?: Security) =>
  render(h(TroubleNote, { trouble: { cause, said, since }, transport, security }));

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

test('when Resend is reached through a proxy, the advice is about the proxy', () => {
  const advice = 'TeamHub reaches Resend through the proxy named in its variable HTTPS_PROXY, HTTP_PROXY or ALL_PROXY. Check the address, the user name and the password there, and that the proxy lets connections to Resend through. Restart TeamHub after a change.';
  // The server's words: `short_of_proxy` in outbound.rs for the first, and ureq's own.
  assert.ok(readFileSync(new URL('../../crates/hub-app/src/outbound.rs', import.meta.url), 'utf8').includes('no connection to the proxy: '));

  for (const said of ['CONNECT proxy failed: no connection to the proxy: io: Connection refused (os error 111)', 'CONNECT proxy failed: proxy server responded 407/407']) {
    const html = note('connection', `Could not reach Resend: ${said}`);
    assert.ok(html.includes(advice), html);
    assert.ok(!html.includes('no firewall keeps it'), html);
  }

  assert.ok(pl[advice]);
});

test('an SMTP server’s trouble comes with what the server said and no advice about Resend', () => {
  for (const cause of ['key', 'sender', 'connection', 'encryption', 'other'] as const) {
    const html = note(cause, 'The mail server refused the sign-in: 535 5.7.8 Wrong user name or password', 'smtp');
    assert.ok(html.includes('The mail server refused the sign-in: 535 5.7.8 Wrong user name or password'), html);
    assert.ok(!html.includes('Resend'), html);
  }
});

const internal =
  "This address leads to the server's internal network (this machine, a private or a link-local address), so the server does not send requests there; only the operator who runs this instance can allow it, in the server's settings";
const noStarttls = 'The mail server does not offer to encrypt the connection (STARTTLS), so nothing was sent to it';
const noSignIn = 'The mail server offers no sign-in with a user name and a password';

test('each fault of an SMTP server says what to do about it', () => {
  const faults: [Trouble['cause'], string, string][] = [
    ['connection', internal, 'name it in TEAM_HUB_ALLOWED_PRIVATE_HOSTS where TeamHub runs'],
    ['connection', 'Could not connect to the mail server: failed to lookup address information: Name or service not known', 'Check how the server’s name is spelled'],
    ['connection', 'Could not connect to the mail server: the name lookup took too long', 'Check how the server’s name is spelled'],
    ['connection', 'Could not connect to the mail server: the name leads to no address', 'Check how the server’s name is spelled'],
    ['connection', 'Could not connect to the mail server: Connection refused (os error 111)', 'Check that the mail server is running and that the port goes with the encryption'],
    ['connection', 'The mail server did not answer in time', 'a firewall may be in the way'],
    ['encryption', 'The connection to the mail server could not be encrypted: invalid peer certificate: UnknownIssuer', 'name the file with its certificate authority in TEAM_HUB_CA'],
    ['encryption', noStarttls, 'STARTTLS is usually at 587, TLS at 465'],
    ['encryption', 'The connection to the mail server could not be encrypted: received corrupt message of type InvalidContentType', 'STARTTLS is usually at 587, TLS at 465'],
    ['key', 'The mail server refused the sign-in: 535 5.7.8 Wrong user name or password', 'Enter a user name and a password this server accepts, and save.'],
    ['key', 'the stored secret "mail:smtp" cannot be read with this instance key', 'Enter a user name and a password this server accepts, and save.'],
    ['key', noSignIn, 'Leave the user name empty if this server asks for no sign-in.'],
    ['sender', 'The mail server did not take the sender: 550 5.7.60 Client does not have permissions to send as this sender', 'Change the sender to an address this server accepts'],
    ['other', 'The mail server did not take the message: 554 5.7.1 Relay access denied', 'This server passes no mail on for TeamHub.'],
    ['other', 'The mail server did not take the message: 550 5.4.5 Daily sending limit exceeded', 'That is the mail server’s own answer'],
    // The server has "relay" in its name and says nothing about passing mail on.
    ['other', 'The mail server did not take the sender: 421 relay.corp.local Service not available, closing transmission channel', 'That is the mail server’s own answer'],
    ['other', 'The mail server did not take the message: 452 4.3.1 smtp-relay.example.com Insufficient system storage', 'That is the mail server’s own answer'],
  ];

  for (const [cause, said, advice] of faults) {
    const html = note(cause, said, 'smtp').replaceAll('&#x27;', "'").replaceAll('&quot;', '"');
    assert.ok(html.includes(said) && html.includes(advice), `${said}: ${html}`);
  }
});

test('a server without encryption that asks for a sign-in needs encryption first: until then the fields for it are closed', () => {
  const said = 'The mail server did not take the sender: 530 5.7.0 Authentication required';
  const first = 'Choose STARTTLS or TLS first, with its port, then enter a user name and a password';

  assert.ok(note('key', said, 'smtp', 'none').includes(first));

  for (const security of ['starttls', 'tls'] as const) {
    const html = note('key', said, 'smtp', security);
    assert.ok(html.includes('Enter a user name and a password this server accepts, and save.') && !html.includes(first), html);
  }
});

test('the words the advice tells faults apart by are those the server says', () => {
  const services = new URL('../../crates/hub-app/src/', import.meta.url);
  const said = ['outbound.rs', 'services/mail/smtp.rs'].map((file) => readFileSync(new URL(file, services), 'utf8')).join('\n');

  for (const words of [internal, noStarttls, noSignIn, 'the name lookup took too long', 'the name leads to no address', 'The connection to the mail server could not be encrypted: ']) {
    assert.ok(said.includes(words), words);
  }

  // Every phrase the server knows a relay that passes nothing on by gets the advice about it.
  const everyMail = said.match(/const OF_EVERY_MAIL: .+? = \[(.+?)\];/s)?.[1] ?? '';
  const relay = [...everyMail.matchAll(/"(.+?)"/g)].map(([, words]) => words).filter((words) => words.includes('relay'));
  assert.ok(relay.length > 0, everyMail);

  for (const words of relay) {
    assert.ok(note('other', `The mail server did not take the message: 554 5.7.1 ${words}`, 'smtp').includes('This server passes no mail on for TeamHub.'), words);
  }
});
